use std::io::{self, BufRead};

use anyhow::bail;
use clap::Subcommand;
use clap_complete::{ArgValueCandidates, CompletionCandidate};

use crate::{Alias, Config, validate_name};

#[derive(Subcommand)]
pub enum AliasCmd {
    /// List all configured aliases and their targets
    List,
    /// Add or update an alias for a server in `rig.toml`.
    ///
    /// # Examples
    ///
    /// ```sh
    /// rig alias add prod root@81.17.99.215:2222 -i ~/.ssh/id_ed25519
    /// rig alias add dev ubuntu@10.0.0.5
    /// echo "$SSH_PASS" | rig alias add box root@10.0.0.8 --password-stdin
    /// rig alias add prod root@new-host --force
    /// ```
    Add {
        /// Short alias name to use in `alias:path` (no `:`, `/`, or spaces)
        name: String,
        /// SSH destination as `[user@]host[:port]`
        target: String,
        /// SSH private key file to authenticate with
        #[arg(short = 'i', long, value_hint = clap::ValueHint::FilePath)]
        key_file: Option<String>,
        /// Read a login password from stdin (stored in plain text in `rig.toml`)
        #[arg(long)]
        password_stdin: bool,
        /// Replace the alias if it already exists
        #[arg(short, long)]
        force: bool,
    },
    /// Remove an alias from `rig.toml`
    Remove {
        /// Alias name to remove
        #[arg(add = ArgValueCandidates::new(alias_names))]
        name: String,
    },
    /// Set the default `alias[:workdir]` for running remote commands
    Use {
        /// Server target as `alias` or `alias:workdir`
        #[arg(value_name = "ALIAS[:DIR]", add = clap_complete::ArgValueCompleter::new(crate::cmd::complete_target))]
        target: crate::cmd::RunTarget,
    },
}

fn alias_names() -> Vec<CompletionCandidate> {
    Config::load()
        .unwrap_or_default()
        .alias
        .iter()
        .map(|(name, alias)| CompletionCandidate::new(name).help(Some(alias.target().into())))
        .collect()
}

pub fn run_alias(command: AliasCmd) -> anyhow::Result<()> {
    let path = Config::locate()?;
    let mut config = Config::read(&path)?;

    match command {
        AliasCmd::List => {
            if config.alias.is_empty() {
                eprintln!("No aliases yet. Add one with: rig alias add <name> [user@]host[:port]");
            }
            let width = config.alias.keys().map(String::len).max().unwrap_or(0);
            for (name, alias) in &config.alias {
                println!("{name:<width$}  {}", alias.target());
            }
        }
        AliasCmd::Add {
            name,
            target,
            key_file,
            password_stdin,
            force,
        } => {
            validate_name(&name)?;
            if config.alias.contains_key(&name) && !force {
                bail!("alias `{name}` already exists, use --force to replace it");
            }
            let password = password_stdin.then(read_password).transpose()?;
            let alias = Alias {
                key_file,
                password,
                ..Alias::from_target(&target)?
            };
            println!("{name} -> {} ({})", alias.target(), path.display());
            config.alias.insert(name, alias);
            config.write(&path)?;
        }
        AliasCmd::Remove { name } => {
            if config.alias.remove(&name).is_none() {
                bail!("no alias named `{name}` in {}", path.display());
            }
            if config
                .default
                .as_deref()
                .is_some_and(|d| d == name || d.starts_with(&format!("{name}:")))
            {
                config.default = None;
            }
            config.write(&path)?;
        }
        AliasCmd::Use { target } => {
            set_default_target(&mut config, &path, &target)?;
        }
    }
    Ok(())
}

pub fn run_use(target: Option<crate::cmd::RunTarget>) -> anyhow::Result<()> {
    let path = Config::locate()?;
    let mut config = Config::read(&path)?;
    match target {
        Some(target) => set_default_target(&mut config, &path, &target),
        None => {
            let (alias, workdir) = config.resolve_target(None)?;
            let name = config
                .default
                .as_deref()
                .map(|d| d.split_once(':').map_or(d, |(a, _)| a))
                .or_else(|| config.alias.keys().next().map(String::as_str))
                .unwrap_or_default();
            match workdir {
                Some(dir) => println!("{name}:{dir} -> {}", alias.target()),
                None => println!("{name} -> {}", alias.target()),
            }
            Ok(())
        }
    }
}

fn set_default_target(
    config: &mut Config,
    path: &std::path::Path,
    target: &crate::cmd::RunTarget,
) -> anyhow::Result<()> {
    let alias = config.alias(&target.alias)?.clone();
    let value = match &target.workdir {
        Some(dir) => format!("{}:{dir}", target.alias),
        None => target.alias.clone(),
    };
    println!("{value} -> {} ({})", alias.target(), path.display());
    config.default = Some(value);
    config.write(path)
}

fn read_password() -> anyhow::Result<String> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let password = line.trim_end_matches(['\r', '\n']);
    if password.is_empty() {
        bail!("--password-stdin given but no password on stdin");
    }
    Ok(password.to_string())
}
