use std::{convert::Infallible, ffi::OsStr, str::FromStr};

use anyhow::{Context, bail};
use clap_complete::{ArgValueCompleter, CompletionCandidate};

use crate::{Config, cmd::cp, ssh};

/// Run a command, script, or interactive shell on an aliased server.
///
/// Commands can also be invoked using the top-level `:` or `<alias>:` shorthand
/// (e.g. `rig : ls -la`, `rig :/dir git status`, or `rig prod:/dir ./script.sh`).
///
/// Target resolution order:
/// 1. Explicit `-t <alias[:dir]>` or `[alias]:[dir]` shorthand
/// 2. Default target saved via `rig use <alias[:dir]>`
/// 3. The sole configured alias when only one exists in `rig.toml`
///
/// Pressing TAB completes remote commands, scripts, flags, and file arguments
/// by querying the remote shell (`fish` or `bash`).
///
/// # Examples
///
/// ```sh
/// # Run on the active/sole server
/// rig : ls -la
/// rig run ls -la
///
/// # Run on a specific server or inside a remote working directory
/// rig prod: systemctl status caddy
/// rig prod:/var/www ./deploy.sh --env prod
/// rig :/var/www git status
/// rig run -t prod:/var/www ./deploy.sh --env prod
///
/// # Run an interactive TUI or open a remote login shell
/// rig -i : htop
/// rig prod:            # bare alias: ssh in
/// rig prod:/var/www    # ssh in, starting in /var/www
/// rig run -i htop
/// ```
#[derive(Debug, Clone, clap::Args)]
pub struct RunCmd {
    /// Server target as `alias` or `alias:workdir` (defaults to the active or sole alias)
    #[arg(short = 't', long = "target", value_name = "ALIAS[:DIR]", add = ArgValueCompleter::new(complete_target))]
    pub target: Option<RunTarget>,
    /// Allocate a TTY for interactive programs, or open a remote login shell if no command is given
    #[arg(short = 'i', long = "interactive")]
    pub interactive: bool,
    /// Command and arguments to execute on the server
    #[arg(
        num_args = 0..,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "COMMAND",
        add = ArgValueCompleter::new(complete_command_args),
    )]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunTarget {
    pub alias: String,
    pub workdir: Option<String>,
}

impl FromStr for RunTarget {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.split_once(':') {
            Some((alias, dir)) => RunTarget {
                alias: alias.to_string(),
                workdir: (!dir.is_empty()).then(|| dir.to_string()),
            },
            None => RunTarget {
                alias: s.to_string(),
                workdir: None,
            },
        })
    }
}

/// Parses a shorthand target like `:`, `:/dir`, `prod:`, or `prod:/dir`.
/// Returns `None` if there is no `:` or if a `/` appears before `:` (a path).
pub(crate) fn parse_shorthand_target(s: &str) -> Option<RunTarget> {
    let (alias, dir) = s.split_once(':')?;
    if alias.contains('/') {
        return None;
    }
    Some(RunTarget {
        alias: alias.to_string(),
        workdir: (!dir.is_empty()).then(|| dir.to_string()),
    })
}

pub(crate) fn is_shorthand_target(s: &str) -> bool {
    parse_shorthand_target(s).is_some()
}

/// Completes alias names (plus `alias:` to descend into a working directory)
/// before `:`, and remote directories after `alias:` or `:`.
pub fn complete_target(current: &OsStr) -> Vec<CompletionCandidate> {
    let Some(input) = current.to_str() else {
        return vec![];
    };
    let config = Config::load().unwrap_or_default();

    match input.split_once(':') {
        Some((name, path)) => {
            let alias = if name.is_empty() {
                config.resolve_target(None).ok().map(|(a, _)| a)
            } else {
                config.alias.get(name)
            };
            let Some(alias) = alias else {
                return vec![];
            };
            let (dir, _) = cp::split_dir(path);
            let names: Vec<String> = ssh::list_dir(alias, dir)
                .into_iter()
                .filter(|n| n.ends_with('/'))
                .collect();
            cp::remote_candidates(name, path, &names)
        }
        None => {
            let mut candidates = Vec::new();
            for (name, alias) in config.alias.iter().filter(|(n, _)| n.starts_with(input)) {
                candidates.push(CompletionCandidate::new(name).help(Some(alias.target().into())));
                candidates.push(
                    CompletionCandidate::new(format!("{name}:"))
                        .help(Some(format!("{} (in dir)", alias.target()).into())),
                );
            }
            candidates
        }
    }
}

/// Completes shorthand targets (`:` and `<alias>:`) alongside built-in
/// subcommands at the top level (`rig <TAB>`).
pub fn complete_external_subcommand() -> Vec<CompletionCandidate> {
    let config = Config::load().unwrap_or_default();
    let mut candidates = Vec::new();
    if let Ok((alias, _)) = config.resolve_target(None) {
        candidates.push(
            CompletionCandidate::new(":")
                .help(Some(format!("{} (default)", alias.target()).into())),
        );
    }
    for (name, alias) in &config.alias {
        candidates
            .push(CompletionCandidate::new(format!("{name}:")).help(Some(alias.target().into())));
    }
    candidates
}

/// Completes the remote command and its arguments (or `[alias]:[dir]` targets)
/// by querying the remote shell.
pub fn complete_command_args(current: &OsStr) -> Vec<CompletionCandidate> {
    let (mut explicit, mut words) = parse_completion_line(Some(current));
    if words.is_empty() {
        return vec![];
    };

    if words.len() == 1 && parse_shorthand_target(&words[0]).is_some() {
        return complete_target(current);
    }
    if explicit.is_none()
        && let Some(target) = parse_shorthand_target(&words[0])
    {
        explicit = Some(target);
        words.remove(0);
    }
    if words.is_empty() {
        return vec![];
    }

    let config = Config::load().unwrap_or_default();
    let Ok((alias, workdir)) = config.resolve_target(explicit.as_ref()) else {
        return vec![];
    };
    ssh::complete_command(alias, workdir, &words)
        .into_iter()
        .map(|(val, help)| CompletionCandidate::new(val).help(help.map(Into::into)))
        .collect()
}

/// Parses the completion command line (`rig -- rig [-t <target>] [run] [-t <target>] <words...>`)
/// up to the cursor, returning any explicit `-t/--target` and the remote command words.
fn parse_completion_line(current: Option<&OsStr>) -> (Option<RunTarget>, Vec<String>) {
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let Some(sep) = args.iter().position(|a| a == "--") else {
        return (None, vec![]);
    };
    let mut words = args[sep + 1..].to_vec();

    if let Some(idx) = std::env::var("_CLAP_COMPLETE_INDEX")
        .ok()
        .and_then(|i| i.parse::<usize>().ok())
    {
        if words.len() == idx {
            words.push(
                current
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }
        words.truncate(idx + 1);
    }
    if let (Some(cur), Some(last)) = (current, words.last_mut()) {
        *last = cur.to_string_lossy().into_owned();
    }

    let mut explicit: Option<RunTarget> = None;
    let mut i = 1; // skip binary name at words[0]
    let mut saw_run = false;

    while i < words.len() {
        let w = &words[i];
        if (w == "-t" || w == "--target") && i + 1 < words.len() {
            explicit = RunTarget::from_str(&words[i + 1]).ok();
            i += 2;
            continue;
        }
        if let Some(val) = w
            .strip_prefix("--target=")
            .or_else(|| w.strip_prefix("-t").filter(|v| !v.is_empty()))
        {
            explicit = RunTarget::from_str(val).ok();
            i += 1;
            continue;
        }
        if (w == "-v" || w == "--verbose" || w == "-i" || w == "--interactive")
            && i + 1 < words.len()
        {
            i += 1;
            continue;
        }
        if !saw_run && w == "run" && i + 1 < words.len() {
            saw_run = true;
            i += 1;
            continue;
        }
        break;
    }

    let cmd_words = if i <= words.len() {
        words[i..].to_vec()
    } else {
        vec![]
    };
    (explicit, cmd_words)
}

impl RunCmd {
    pub fn run(
        &self,
        global_target: Option<&RunTarget>,
        global_interactive: bool,
    ) -> anyhow::Result<()> {
        let explicit = self.target.as_ref().or(global_target);
        let (shorthand, cmd_args) = match (
            explicit,
            self.command.first().and_then(|s| parse_shorthand_target(s)),
        ) {
            (None, Some(t)) => (Some(t), &self.command[1..]),
            _ => (None, self.command.as_slice()),
        };
        // A bare `alias:` / `:` with nothing after it means "ssh in": open a login shell.
        let interactive =
            self.interactive || global_interactive || (shorthand.is_some() && cmd_args.is_empty());

        if cmd_args.is_empty() && !interactive {
            bail!("no command given (pass `-i` / `--interactive` to open an interactive shell)");
        }

        let config = Config::load()?;
        let (alias, workdir) = config.resolve_target(explicit.or(shorthand.as_ref()))?;

        let mut script = String::from(
            "for p in /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.sh \
             \"$HOME/.nix-profile/etc/profile.d/nix.sh\"; do \
             [ -f \"$p\" ] && . \"$p\" >/dev/null 2>&1 && break; done\n",
        );
        if let Some(dir) = workdir {
            script.push_str(&format!("cd -- {} || exit 1\n", ssh::quote_path(dir)));
        }
        if cmd_args.is_empty() {
            script.push_str("exec \"${SHELL:-sh}\" -l");
        } else {
            let cmd_str = if cmd_args.len() == 1 {
                cmd_args[0].clone()
            } else {
                cmd_args
                    .iter()
                    .map(|arg| ssh::quote_path(arg))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            script.push_str(&cmd_str);
        }

        let extra = if interactive {
            vec!["-tt".to_string()]
        } else {
            vec![]
        };
        let mut cmd = ssh::command(alias, &extra, &script)?;
        let status = cmd.status().context("failed to start ssh")?;
        if !status.success() {
            bail!("remote command failed: {status}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_run_target() {
        assert_eq!(
            "prod".parse::<RunTarget>().unwrap(),
            RunTarget {
                alias: "prod".into(),
                workdir: None,
            }
        );
        assert_eq!(
            "prod:".parse::<RunTarget>().unwrap(),
            RunTarget {
                alias: "prod".into(),
                workdir: None,
            }
        );
        assert_eq!(
            "prod:/var/www".parse::<RunTarget>().unwrap(),
            RunTarget {
                alias: "prod".into(),
                workdir: Some("/var/www".into()),
            }
        );
        assert_eq!(
            "prod:~/app".parse::<RunTarget>().unwrap(),
            RunTarget {
                alias: "prod".into(),
                workdir: Some("~/app".into()),
            }
        );
    }
}
