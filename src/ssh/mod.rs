//! Runs commands on aliased servers through the system `ssh`, so that
//! `~/.ssh/config`, the agent and `known_hosts` all keep working.

use std::{
    env, fs,
    io::Read,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use crate::Alias;

const ASKPASS_ENV: &str = "RIG_ASKPASS_PASSWORD";

/// Longest a TAB press may block the prompt, however broken the server is.
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(5);

/// If this process was started by ssh as its `SSH_ASKPASS` helper, prints the
/// password and exits. ssh also asks yes/no questions through this helper
/// (e.g. unknown host keys), so anything else is refused rather than answered
/// with the password.
pub fn answer_askpass() {
    let Some(password) = env::var_os(ASKPASS_ENV) else {
        return;
    };
    let prompt = env::args().nth(1).unwrap_or_default().to_lowercase();
    if prompt.contains("password") {
        println!("{}", password.to_string_lossy());
        std::process::exit(0);
    }
    std::process::exit(1);
}

/// ssh options selecting this alias's user, port and key.
pub fn options(alias: &Alias) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(user) = &alias.user {
        args.extend(["-l".to_string(), user.clone()]);
    }
    if let Some(port) = alias.port {
        args.extend(["-p".to_string(), port.to_string()]);
    }
    if let Some(key) = &alias.key_file {
        args.extend(["-i".to_string(), key.clone()]);
        // Otherwise a full agent can burn through MaxAuthTries before this key.
        args.extend(["-o".to_string(), "IdentitiesOnly=yes".to_string()]);
    }
    if alias.password.is_some() {
        args.extend(["-o".to_string(), "NumberOfPasswordPrompts=1".to_string()]);
    }
    args
}

/// Hands the alias's password (if any) to ssh, or anything that spawns ssh.
pub fn apply_password(cmd: &mut Command, alias: &Alias) -> anyhow::Result<()> {
    if let Some(password) = &alias.password {
        cmd.env(ASKPASS_ENV, password)
            .env("SSH_ASKPASS", env::current_exe()?)
            .env("SSH_ASKPASS_REQUIRE", "force");
    }
    Ok(())
}

/// An `ssh` invocation that runs `script` with `sh`, whatever the login shell is.
pub fn command(alias: &Alias, extra_options: &[String], script: &str) -> anyhow::Result<Command> {
    let mut cmd = Command::new("ssh");
    cmd.args(options(alias)).args(extra_options);
    apply_password(&mut cmd, alias)?;
    cmd.arg(&alias.host)
        .arg(format!("sh -c {}", login_shell_word(script)));
    Ok(cmd)
}

/// Quotes a word for the login shell, which may be fish rather than POSIX.
/// They disagree about `\'` inside single quotes, so this avoids quotes. Only
/// punctuation gets a backslash, as fish gives `\n`, `\x` and friends a meaning.
fn login_shell_word(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            // `\<newline>` is a line continuation, so it needs quoting after all.
            '\n' => out.push_str("'\n'"),
            c if c.is_ascii_punctuation() || c.is_ascii_whitespace() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// Lists a remote directory for completion: names only, directories with a
/// trailing `/`. Returns nothing on any failure, as completions must stay quiet.
pub fn list_dir(alias: &Alias, dir: &str) -> Vec<String> {
    // -L so a symlink to a directory gets its `/` and completion can descend.
    let dir = if dir.is_empty() { "." } else { dir };
    let script = format!("ls -1ApL -- {} 2>/dev/null", quote_path(dir));
    query_completion(alias, &script).unwrap_or_default()
}

/// Asks the remote shell to complete `words`, optionally after `cd`-ing into
/// `dir`. Uses fish (`complete -C`) when installed, as it returns descriptions
/// alongside values (`value\tdesc`), and falls back to bash's `compgen`.
pub fn complete_command(
    alias: &Alias,
    dir: Option<&str>,
    words: &[String],
) -> Vec<(String, Option<String>)> {
    if words.is_empty() {
        return Vec::new();
    }
    let mut script = String::from(
        "for p in /nix/var/nix/profiles/default/etc/profile.d/nix-daemon.sh \
         \"$HOME/.nix-profile/etc/profile.d/nix.sh\"; do \
         [ -f \"$p\" ] && . \"$p\" >/dev/null 2>&1 && break; done\n",
    );
    if let Some(dir) = dir.filter(|d| !d.is_empty()) {
        script.push_str(&format!(
            "cd -- {} 2>/dev/null || exit 0\n",
            quote_path(dir)
        ));
    }
    let quoted_words = words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
    let last = quote(words.last().unwrap());
    let fish_cmd = if words.len() == 1 {
        r#"set -l cmd (string replace -r '^([\'"])(.*)\1$' '$2' -- (string escape -- $argv[1])); complete -C "$cmd""#
    } else {
        r#"set -l cur (string replace -r '^([\'"])(.*)\1$' '$2' -- (string escape -- $argv[-1])); set -l cmd (string join " " -- (string escape -- $argv[1..-2]) $cur); complete -C "$cmd""#
    };
    let bash_flag = if words.len() == 1 { "-cdf" } else { "-f" };
    script.push_str(&format!(
        "if command -v fish >/dev/null 2>&1; then \
         fish --no-config -c {} -- {quoted_words} 2>/dev/null; \
         elif command -v bash >/dev/null 2>&1; then \
         bash -c 'compgen {bash_flag} -- \"$1\"' -- {last} 2>/dev/null; \
         fi",
        quote(fish_cmd),
    ));

    query_completion(alias, &script)
        .unwrap_or_default()
        .into_iter()
        .filter(|line| !line.is_empty())
        .map(|line| match line.split_once('\t') {
            Some((val, desc)) if !desc.is_empty() => (val.to_string(), Some(desc.to_string())),
            Some((val, _)) => (val.to_string(), None),
            None => (line, None),
        })
        .collect()
}

fn query_completion(alias: &Alias, script: &str) -> Option<Vec<String>> {
    let mut cmd = command(alias, &completion_options(alias), script).ok()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // A persisted master can keep stderr open, which must not be a pipe.
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    let (done, result) = mpsc::channel();
    thread::spawn(move || {
        let mut output = String::new();
        let read = stdout.read_to_string(&mut output);
        let _ = done.send(read.map(|_| output));
    });

    let output = result.recv_timeout(COMPLETION_TIMEOUT);
    if output.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let output = output.ok()?.ok()?;
    Some(output.lines().map(str::to_string).collect())
}

/// Reuses one connection across TAB presses, without which each would pay for
/// a full handshake. Never prompts: there is no sensible way to at a TAB press.
fn completion_options(alias: &Alias) -> Vec<String> {
    let mut opts = vec!["ConnectTimeout=3".to_string()];
    if let Some(socket) = control_socket() {
        opts.push("ControlMaster=auto".to_string());
        opts.push(format!("ControlPath={}", socket.display()));
        opts.push("ControlPersist=300".to_string());
    }
    // BatchMode also disables askpass, which a password alias depends on.
    if alias.password.is_none() {
        opts.push("BatchMode=yes".to_string());
    }
    opts.into_iter()
        .flat_map(|o| ["-o".to_string(), o])
        .collect()
}

fn control_socket() -> Option<PathBuf> {
    let base = env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".cache")))?;
    let dir = base.join("rig");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .ok()?;
    // %C expands to 40 hex chars, and ssh adds a temporary 17 char suffix while
    // binding. Past the ~104 byte socket limit ssh would refuse to run at all, so
    // give up on sharing and let completions be slower instead of broken.
    let path = dir.join("ssh-%C");
    (path.as_os_str().len() - 2 + 40 + 17 < 104).then_some(path)
}

/// Quotes `value` as a single shell word.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// Like [`quote`], but keeps a leading `~` meaning the home directory.
pub fn quote_path(path: &str) -> String {
    match path.strip_prefix('~') {
        Some("") => r#""$HOME""#.to_string(),
        Some(rest) if rest.starts_with('/') => format!(r#""$HOME"{}"#, quote(rest)),
        _ => quote(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_for_the_shell() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
    }

    /// Every printable ASCII character, plus the trickier whitespace and UTF-8.
    fn nasty_string() -> String {
        let mut value: String = (0x20u8..0x7f).map(char::from).collect();
        value.push_str("\t\nnew line \\n \\' '\\'' é ☃");
        value
    }

    #[test]
    fn login_shell_word_means_the_same_in_every_shell() {
        let value = nasty_string();
        let word = login_shell_word(&value);
        let mut checked = 0;
        for shell in ["sh", "bash", "zsh", "fish"] {
            // Not every machine has every shell, but sh is always there.
            let Ok(out) = Command::new(shell)
                .arg("-c")
                .arg(format!("printf %s {word}"))
                .output()
            else {
                continue;
            };
            assert_eq!(String::from_utf8_lossy(&out.stdout), value, "{shell}");
            checked += 1;
        }
        assert!(checked > 0);
    }

    #[test]
    fn keeps_home_expansion() {
        assert_eq!(quote_path("~"), r#""$HOME""#);
        assert_eq!(quote_path("~/my dir"), r#""$HOME"'/my dir'"#);
        assert_eq!(quote_path("~other"), "'~other'");
        assert_eq!(quote_path("/root"), "'/root'");
    }

    #[test]
    fn options_map_alias_fields() {
        let alias = Alias {
            key_file: Some("~/.ssh/id".into()),
            ..Alias::from_target("root@host:2222").unwrap()
        };
        let opts = options(&alias).join(" ");
        assert_eq!(opts, "-l root -p 2222 -i ~/.ssh/id -o IdentitiesOnly=yes");
    }

    #[test]
    fn batch_mode_only_without_password() {
        let mut alias = Alias::from_target("host").unwrap();
        assert!(completion_options(&alias).contains(&"BatchMode=yes".to_string()));
        alias.password = Some("x".into());
        assert!(!completion_options(&alias).contains(&"BatchMode=yes".to_string()));
    }
}
