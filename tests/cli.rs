//! Drives the real binary with a throwaway config. A fake `ssh` on PATH drops
//! the options and runs the remote command locally, so no server is needed.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU32, Ordering},
};

struct Env {
    root: PathBuf,
}

impl Env {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // Outside the repo: config lookup walks up from the working directory, so
        // anywhere inside it would pick up (and write to) a real rig.toml.
        let root = std::env::temp_dir().join(format!(
            "rig-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("cwd")).unwrap();

        // Everything up to the host is options; what's left is the remote command.
        let ssh = root.join("bin/ssh");
        fs::write(
            &ssh,
            r#"#!/bin/sh
while [ $# -gt 0 ]; do
    case "$1" in
        -C|-t|-tt) shift ;;
        -*) shift 2 ;;
        *) shift; break ;;
    esac
done
exec sh -c "$*"
"#,
        )
        .unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
        Env { root }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rig"));
        let path = format!(
            "{}:{}",
            self.root.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        cmd.current_dir(self.root.join("cwd"))
            .env("PATH", path)
            .env("HOME", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env_remove("XDG_CACHE_HOME")
            .env_remove("COMPLETE");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Candidates as zsh would receive them, for `words`, completing the last.
    fn complete(&self, words: &[&str]) -> Vec<String> {
        let out = self
            .cmd()
            .env("COMPLETE", "zsh")
            .env("_CLAP_IFS", "\n")
            .env("_CLAP_COMPLETE_INDEX", (words.len() - 1).to_string())
            .arg("--")
            .args(words)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn remote(&self) -> PathBuf {
        let dir = self.root.join("remote");
        fs::create_dir_all(dir.join("root/sub")).unwrap();
        fs::write(dir.join("root/file.txt"), "hello").unwrap();
        fs::write(dir.join("root/my file"), "spaces").unwrap();
        fs::write(dir.join("root/.hidden"), "").unwrap();
        fs::write(dir.join("root/sub/nested"), "deep").unwrap();
        dir
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn alias_add_list_remove() {
    let env = Env::new();
    assert_eq!(env.ok(&["alias", "list"]), "");

    env.ok(&[
        "alias",
        "add",
        "prod",
        "root@1.2.3.4:2222",
        "-i",
        "~/.ssh/id",
    ]);
    env.ok(&["alias", "add", "dev", "example.com"]);
    assert_eq!(
        env.ok(&["alias", "list"]),
        "dev   example.com\nprod  root@1.2.3.4:2222\n"
    );

    assert!(!env.run(&["alias", "add", "dev", "other"]).status.success());
    env.ok(&["alias", "add", "dev", "other", "--force"]);

    env.ok(&["alias", "remove", "dev"]);
    assert!(!env.run(&["alias", "remove", "dev"]).status.success());
    assert_eq!(env.ok(&["alias", "list"]), "prod  root@1.2.3.4:2222\n");
}

#[test]
fn config_file_is_private_and_password_stays_out_of_list() {
    let env = Env::new();
    let mut child = env
        .cmd()
        .args(["alias", "add", "prod", "root@host", "--password-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    use std::io::Write;
    writeln!(child.stdin.take().unwrap(), "s3cret").unwrap();
    assert!(child.wait().unwrap().success());

    let file = env.root.join("config/rig/rig.toml");
    assert!(fs::read_to_string(&file).unwrap().contains("s3cret"));
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!env.ok(&["alias", "list"]).contains("s3cret"));
}

#[test]
fn nearest_project_config_wins() {
    let env = Env::new();
    let nested = env.root.join("cwd/deep/er");
    fs::create_dir_all(&nested).unwrap();
    fs::write(
        env.root.join("cwd/rig.toml"),
        "[alias.local]\nhost = \"h\"\n",
    )
    .unwrap();
    let out = env
        .cmd()
        .current_dir(nested)
        .args(["alias", "list"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "local  h\n");
}

#[test]
fn completes_alias_names_with_their_targets() {
    let env = Env::new();
    env.ok(&["alias", "add", "prod", "root@host:22"]);
    env.ok(&["alias", "add", "dev", "example.com"]);
    assert_eq!(env.complete(&["rig", "cp", "pr"]), ["prod:\troot@host:22"]);
    // An empty word also offers flags, which clap lists after the values.
    assert_eq!(
        env.complete(&["rig", "alias", "remove", ""])[..2],
        ["dev\texample.com", "prod\troot@host:22"]
    );
}

#[test]
fn completes_local_paths_alongside_aliases() {
    let env = Env::new();
    env.ok(&["alias", "add", "prod", "host"]);
    fs::write(env.root.join("cwd/program"), "").unwrap();
    assert_eq!(
        env.complete(&["rig", "cp", "pro"]),
        ["prod:\thost", "program"]
    );
}

#[test]
fn completes_remote_paths() {
    let env = Env::new();
    env.ok(&["alias", "add", "s", "host"]);
    let root = env.remote().join("root");
    let root = root.to_str().unwrap();

    let at = |rest: &str| format!("s:{root}/{rest}");
    assert_eq!(
        env.complete(&["rig", "cp", &at("")]),
        [at("file.txt"), at("my file"), at("sub/")]
    );
    assert_eq!(env.complete(&["rig", "cp", &at("f")]), [at("file.txt")]);
    assert_eq!(env.complete(&["rig", "cp", &at(".")]), [at(".hidden")]);
    assert_eq!(
        env.complete(&["rig", "cp", &at("sub/")]),
        [at("sub/nested")]
    );
    assert_eq!(env.complete(&["rig", "cp", &at("")]).len(), 3);
    // Second positional too, and a path with shell metacharacters stays inert.
    assert_eq!(
        env.complete(&["rig", "cp", "x", &at("f")]),
        [at("file.txt")]
    );
    assert!(
        env.complete(&["rig", "cp", &at("$(touch pwned)/")])
            .is_empty()
    );
    assert!(!env.root.join("cwd/pwned").exists());
}

#[test]
fn unknown_alias_completes_to_nothing_and_fails_clearly() {
    let env = Env::new();
    assert!(env.complete(&["rig", "cp", "nope:/"]).is_empty());
    let out = env.run(&["cp", "nope:/x", "dest"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown alias `nope`"));
}

#[test]
fn broken_config_does_not_break_completion() {
    let env = Env::new();
    fs::write(env.root.join("cwd/rig.toml"), "not [valid").unwrap();
    let out = env
        .cmd()
        .env("COMPLETE", "zsh")
        .env("_CLAP_COMPLETE_INDEX", "2")
        .args(["--", "rig", "cp", "x:"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    assert!(!env.run(&["alias", "list"]).status.success());
}

#[test]
fn askpass_only_answers_password_prompts() {
    let env = Env::new();
    let ask = |prompt: &str| {
        env.cmd()
            .env("RIG_ASKPASS_PASSWORD", "s3cret")
            .arg(prompt)
            .output()
            .unwrap()
    };
    let out = ask("root@host's password: ");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"s3cret\n");

    let out = ask("Are you sure you want to continue connecting (yes/no)? ");
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
}

#[test]
fn cp_uploads_and_downloads() {
    for extra in [&[][..], &["--progress"][..], &["--fast"][..]] {
        let env = Env::new();
        env.ok(&["alias", "add", "s", "host"]);
        let remote = env.remote();
        let remote = remote.to_str().unwrap();
        let cwd = env.root.join("cwd");

        // Download: placed inside a directory that gets created.
        let from = format!("s:{remote}/root");
        let args = [&["cp", from.as_str(), "down"][..], extra].concat();
        env.ok(&args);
        assert_eq!(
            fs::read_to_string(cwd.join("down/root/sub/nested")).unwrap(),
            "deep"
        );
        assert_eq!(
            fs::read_to_string(cwd.join("down/root/my file")).unwrap(),
            "spaces"
        );

        // Trailing slash: contents only.
        let from = format!("s:{remote}/root/sub/");
        let args = [&["cp", from.as_str(), "flat"][..], extra].concat();
        env.ok(&args);
        assert_eq!(fs::read_to_string(cwd.join("flat/nested")).unwrap(), "deep");

        // Upload, including a single file into a new directory with a space.
        let dest = format!("s:{remote}/up load");
        let args = [&["cp", "down/root/file.txt", dest.as_str()][..], extra].concat();
        env.ok(&args);
        assert_eq!(
            fs::read_to_string(format!("{remote}/up load/file.txt")).unwrap(),
            "hello"
        );
    }
}

#[test]
fn cp_reports_a_missing_source() {
    let env = Env::new();
    env.ok(&["alias", "add", "s", "host"]);
    let out = env.run(&["cp", "s:/definitely/not/here", "dest"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("sending side failed"));
}

#[test]
fn run_executes_remote_commands_and_scripts() {
    let env = Env::new();
    env.ok(&["alias", "add", "s", "host"]);
    let root = env.remote().join("root");
    let root_str = root.to_str().unwrap();

    // Create a script on the "remote"
    let script_path = root.join("greet.sh");
    fs::write(&script_path, "#!/bin/sh\necho \"hi $1 from $(pwd)\"\n").unwrap();
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();

    // Bare `rig <cmd>` without `:` or `run` is rejected as an unrecognized subcommand
    let bare = env.run(&["ls", "-la"]);
    assert!(!bare.status.success());
    assert!(
        String::from_utf8_lossy(&bare.stderr).contains("unrecognized subcommand 'ls'"),
        "stderr: {}",
        String::from_utf8_lossy(&bare.stderr)
    );

    // Sole alias auto-selected: works via `rig : <cmd>` and `rig run <cmd>`
    assert_eq!(env.ok(&[":", "echo", "shorthand"]), "shorthand\n");
    assert_eq!(env.ok(&["run", "echo", "hello", "world"]), "hello world\n");

    // Shorthand `alias:workdir` and `:workdir`
    let target = format!("s:{root_str}");
    let out = env.ok(&[&target, "./greet.sh", "shorthand-dir"]);
    assert!(out.starts_with("hi shorthand-dir from "));
    assert!(out.trim_end().ends_with("/remote/root"));

    let colon_dir = format!(":{root_str}");
    let out = env.ok(&[&colon_dir, "./greet.sh", "colon-dir"]);
    assert!(out.starts_with("hi colon-dir from "));
    assert!(out.trim_end().ends_with("/remote/root"));

    // Explicit -t with workdir on `rig run -t ...`
    let out = env.ok(&["run", "-t", &target, "./greet.sh", "rig"]);
    assert!(out.starts_with("hi rig from "));
    assert!(out.trim_end().ends_with("/remote/root"));

    // Multiple aliases require `rig use` (or `rig alias use`), `alias:`, or `-t`
    env.ok(&["alias", "add", "other", "host2"]);
    let err = env.run(&[":", "echo", "hi"]);
    assert!(!err.status.success());
    assert!(
        String::from_utf8_lossy(&err.stderr).contains("multiple aliases configured"),
        "stderr: {}",
        String::from_utf8_lossy(&err.stderr)
    );
    assert_eq!(
        env.ok(&["other:", "echo", "via-alias-colon"]),
        "via-alias-colon\n"
    );

    // Select a default target (including a working directory) via `rig use`
    env.ok(&["use", &target]);
    let out = env.ok(&[":", "./greet.sh", "default-dir"]);
    assert!(out.starts_with("hi default-dir from "));
    assert!(out.trim_end().ends_with("/remote/root"));

    // Interactive flag (-i / --interactive) allocates TTY and works with `:` or `run`
    assert_eq!(
        env.ok(&["-i", ":", "echo", "interactive-cmd"]),
        "interactive-cmd\n"
    );
    assert_eq!(
        env.ok(&["run", "-i", "echo", "interactive-run"]),
        "interactive-run\n"
    );

    // A bare `alias:` (or `:`) with no command opens a login shell in the workdir
    let shell = env.root.join("bin/login-shell");
    fs::write(&shell, "#!/bin/sh\necho \"login $1 in $(pwd)\"\n").unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
    let out = String::from_utf8(
        env.cmd()
            .env("SHELL", &shell)
            .arg(&target)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(out.starts_with("login -l in "), "out: {out}");
    assert!(out.trim_end().ends_with("/remote/root"), "out: {out}");
    let out = env
        .cmd()
        .env("SHELL", &shell)
        .arg("other:")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("login -l in "));

    // Non-zero exit propagates
    assert!(!env.run(&[":", "false"]).status.success());
}

#[test]
fn run_completes_targets_and_remote_commands() {
    let env = Env::new();
    env.ok(&["alias", "add", "prod", "root@host:22"]);
    let root = env.remote().join("root");
    let root_str = root.to_str().unwrap();

    // Top-level `rig c<TAB>` completes only rig's own `cp` subcommand (no remote commands)
    assert_eq!(
        env.complete(&["rig", "c"]),
        ["cp\tFast recursive copy between local paths and aliased servers"]
    );
    // Top-level `rig pr<TAB>` completes `prod:` shorthand target
    assert_eq!(env.complete(&["rig", "pr"]), ["prod:\troot@host:22"]);

    // Target completion on `-t` and `use`: alias and alias:
    assert_eq!(
        env.complete(&["rig", "-t", "pr"]),
        ["prod\troot@host:22", "prod:\troot@host:22 (in dir)"]
    );
    assert_eq!(
        env.complete(&["rig", "use", "pr"]),
        ["prod\troot@host:22", "prod:\troot@host:22 (in dir)"]
    );

    // Target directory completion after `alias:` (only directories) on `-t` and shorthand `rig alias:/`
    let at = |rest: &str| format!("prod:{root_str}/{rest}");
    assert_eq!(env.complete(&["rig", "-t", &at("")]), [at("sub/")]);
    assert_eq!(env.complete(&["rig", &at("")]), [at("sub/")]);

    let colon_at = |rest: &str| format!(":{root_str}/{rest}");
    assert_eq!(env.complete(&["rig", &colon_at("")]), [colon_at("sub/")]);

    // Shorthand `rig prod:/dir/ ls f<TAB>` and `rig :/dir/ ls f<TAB>`
    let shorthand_files = env.complete(&["rig", &at(""), "ls", "f"]);
    assert!(
        shorthand_files
            .iter()
            .any(|c| c == "file.txt" || c.starts_with("file.txt\t")),
        "got: {shorthand_files:?}"
    );
    let colon_files = env.complete(&["rig", &colon_at(""), "ls", "f"]);
    assert!(
        colon_files
            .iter()
            .any(|c| c == "file.txt" || c.starts_with("file.txt\t")),
        "got: {colon_files:?}"
    );

    // Remote command & argument completions via `rig run -t ...` and `rig : ...`
    let file_candidates =
        env.complete(&["rig", "run", "-t", &format!("prod:{root_str}"), "ls", "f"]);
    assert!(
        file_candidates
            .iter()
            .any(|c| c == "file.txt" || c.starts_with("file.txt\t")),
        "got: {file_candidates:?}"
    );

    // Set default with workdir and complete via `rig : ls f<TAB>` and `rig : ls -<TAB>`
    env.ok(&["use", &format!("prod:{root_str}")]);
    let direct_files = env.complete(&["rig", ":", "ls", "f"]);
    assert!(
        direct_files
            .iter()
            .any(|c| c == "file.txt" || c.starts_with("file.txt\t")),
        "got: {direct_files:?}"
    );
    let flag_candidates = env.complete(&["rig", ":", "ls", "-"]);
    assert!(
        flag_candidates
            .iter()
            .any(|c| c == "-a" || c.starts_with("-a\t")),
        "got: {flag_candidates:?}"
    );
    let long_flag_candidates = env.complete(&["rig", ":", "git", "--v"]);
    assert!(
        long_flag_candidates
            .iter()
            .any(|c| c == "--version" || c.starts_with("--version\t")),
        "got: {long_flag_candidates:?}"
    );
}

#[test]
fn tunnel_forwards_a_port() {
    let env = Env::new();
    // Replace the fake ssh with one that just reports how it was called.
    let ssh = env.root.join("bin/ssh");
    fs::write(&ssh, "#!/bin/sh\necho \"$@\"\n").unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();

    env.ok(&["alias", "add", "prod", "root@example.com:2222"]);
    assert_eq!(
        env.ok(&["tunnel", "8080"]),
        "-l root -p 2222 -N -L 8080:localhost:8080 example.com\n"
    );

    env.ok(&["alias", "add", "db", "pg.internal"]);
    assert_eq!(
        env.ok(&["tunnel", "-t", "db", "15432:5432"]),
        "-N -L 15432:localhost:5432 pg.internal\n"
    );
    assert_eq!(
        env.ok(&["-t", "prod", "tunnel", "3000"]),
        "-l root -p 2222 -N -L 3000:localhost:3000 example.com\n"
    );
    assert!(!env.run(&["-t", "prod", "tunnel", "nope"]).status.success());
}
