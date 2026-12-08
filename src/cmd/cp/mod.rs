use std::{
    convert::Infallible,
    ffi::OsStr,
    io::{Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    str::FromStr,
    time::Instant,
};

use anyhow::{Context, bail};
use clap_complete::{
    ArgValueCompleter, CompletionCandidate, PathCompleter, engine::ValueCompleter,
};

use crate::{
    ssh, {Alias, Config},
};

/// Fast recursive copy between local paths and aliased servers.
///
/// Streams `tar` over SSH (compressed by default unless `--fast`), supporting
/// local-to-remote, remote-to-local, and direct server-to-server transfers.
///
/// `FROM` is placed inside the directory `TO`, which is created if missing. A
/// trailing slash on `FROM` copies its contents instead, like `rsync`. For a
/// local path whose name contains `:`, prefix it with `./` (e.g. `./a:b`).
///
/// # Examples
///
/// ```sh
/// # Upload ./data into /root/backups/data (creates destination if missing)
/// rig cp ./data prod:/root/backups
///
/// # Trailing slash copies the contents of ./dist directly into /var/www/site
/// rig cp ./dist/ prod:/var/www/site
///
/// # Download remote logs with live transfer speed
/// rig cp prod:~/logs/ ./logs --progress
///
/// # Stream directly between two servers without landing files locally
/// rig cp staging:/var/backups/db.dump prod:/var/restore
/// ```
#[derive(Debug, Clone, clap::Args)]
pub struct CpCmd {
    /// Source: a local path or `alias:path`
    #[arg(add = ArgValueCompleter::new(complete_paths))]
    from: PathEntry,
    /// Destination directory: a local path or `alias:path`
    #[arg(add = ArgValueCompleter::new(complete_paths))]
    to: PathEntry,
    /// Show bytes transferred and speed
    #[arg(long)]
    progress: bool,
    /// Skip compression, for fast links or incompressible data
    #[arg(long)]
    fast: bool,
    /// Use `rsync` instead of `tar`, to skip files that are already there
    #[arg(long)]
    rsync: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PathEntry {
    Alias(String, PathBuf),
    System(PathBuf),
}

impl FromStr for PathEntry {
    type Err = Infallible;

    /// Same rule as scp: `name:path` is remote unless a `/` comes before the
    /// `:`, so `./a:b` is how to name a local file with a colon in it.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.split_once(':') {
            Some((name, path)) if !name.is_empty() && !name.contains('/') => {
                PathEntry::Alias(name.to_string(), PathBuf::from(path))
            }
            _ => PathEntry::System(PathBuf::from(s)),
        })
    }
}

impl PathEntry {
    fn path(&self) -> &str {
        let (PathEntry::Alias(_, path) | PathEntry::System(path)) = self;
        // Built from a &str in from_str.
        path.to_str().unwrap_or_default()
    }

    fn resolve<'c>(&self, config: &'c Config) -> anyhow::Result<Option<&'c Alias>> {
        match self {
            PathEntry::Alias(name, _) => config.alias(name).map(Some),
            PathEntry::System(_) => Ok(None),
        }
    }
}

/// Completes alias names and local paths, then remote paths after `alias:`.
pub fn complete_paths(current: &OsStr) -> Vec<CompletionCandidate> {
    let Some(input) = current.to_str() else {
        return vec![];
    };
    // A broken config must not print errors into the prompt.
    let config = Config::load().unwrap_or_default();

    match PathEntry::from_str(input) {
        Ok(PathEntry::Alias(name, _)) => {
            let Some(alias) = config.alias.get(&name) else {
                return vec![];
            };
            let (_, path) = input.split_at(name.len() + 1);
            let (dir, _) = split_dir(path);
            let names = ssh::list_dir(alias, dir);
            remote_candidates(&name, path, &names)
        }
        _ => {
            let mut candidates = alias_candidates(&config, input);
            candidates.extend(PathCompleter::any().complete(current));
            candidates
        }
    }
}

fn alias_candidates(config: &Config, prefix: &str) -> Vec<CompletionCandidate> {
    config
        .alias
        .iter()
        .filter(|(name, _)| name.starts_with(prefix))
        .map(|(name, alias)| {
            CompletionCandidate::new(format!("{name}:")).help(Some(alias.target().into()))
        })
        .collect()
}

/// Splits at the last `/`, into the directory to list and the partial name.
pub(crate) fn split_dir(path: &str) -> (&str, &str) {
    path.rfind('/').map_or(("", path), |i| path.split_at(i + 1))
}

pub(crate) fn remote_candidates(
    alias: &str,
    path: &str,
    names: &[String],
) -> Vec<CompletionCandidate> {
    let (dir, partial) = split_dir(path);
    let candidate = |name: &str| CompletionCandidate::new(format!("{alias}:{dir}{name}"));

    // `ls -A` omits these, but they are valid places to continue from.
    if partial == ".." || (partial == "~" && dir.is_empty()) {
        return vec![candidate(&format!("{partial}/"))];
    }
    names
        .iter()
        .filter(|name| name.starts_with(partial))
        // As in local shells, dotfiles only show up once asked for.
        .filter(|name| partial.starts_with('.') || !name.starts_with('.'))
        .map(|name| candidate(name))
        .collect()
}

impl CpCmd {
    pub fn run(&self) -> anyhow::Result<()> {
        let config = Config::load()?;
        let from = self.from.resolve(&config)?;
        let to = self.to.resolve(&config)?;
        if self.rsync {
            self.run_rsync(from, to)
        } else {
            self.run_tar(from, to)
        }
    }

    fn run_tar(&self, from: Option<&Alias>, to: Option<&Alias>) -> anyhow::Result<()> {
        let (dir, member) = tar_source(self.from.path());
        let dest = match self.to.path() {
            "" => ".",
            dest => dest,
        };
        let create = format!(
            "exec tar -cf - -C {} {}",
            ssh::quote_path(dir),
            ssh::quote(member)
        );
        let dest = ssh::quote_path(dest);
        let extract = format!("mkdir -p -- {dest} && exec tar -xf - -C {dest}");

        let mut source = self.endpoint(from, &create)?;
        // Keeps macOS tar from writing `._*` metadata files onto the server.
        source.env("COPYFILE_DISABLE", "1");
        let mut sink = self.endpoint(to, &extract)?;

        let mut source = source
            .stdout(Stdio::piped())
            .spawn()
            .context("failed to start the sending side")?;
        let stdout = source.stdout.take().context("no stdout on source")?;

        if self.progress {
            let mut sink = sink
                .stdin(Stdio::piped())
                .spawn()
                .context("failed to start the receiving side")?;
            let stdin = sink.stdin.take().context("no stdin on sink")?;
            let pumped = pump(stdout, stdin);
            // A dead receiver surfaces as a broken pipe; its exit status says more.
            finish(source, sink).and(pumped.map(|_| ()))
        } else {
            let sink = sink
                .stdin(Stdio::from(stdout))
                .spawn()
                .context("failed to start the receiving side")?;
            finish(source, sink)
        }
    }

    /// Runs `script` locally, or over ssh when `alias` is set.
    fn endpoint(&self, alias: Option<&Alias>, script: &str) -> anyhow::Result<Command> {
        match alias {
            Some(alias) => ssh::command(alias, &self.transfer_options(), script),
            None => {
                let mut cmd = Command::new("sh");
                cmd.arg("-c").arg(script);
                Ok(cmd)
            }
        }
    }

    fn transfer_options(&self) -> Vec<String> {
        // Compression is decided once per connection, so transfers get their
        // own instead of sharing the one completions keep open.
        if self.fast {
            vec![]
        } else {
            vec!["-C".to_string()]
        }
    }

    fn run_rsync(&self, from: Option<&Alias>, to: Option<&Alias>) -> anyhow::Result<()> {
        let alias = match (from, to) {
            (Some(_), Some(_)) => bail!("--rsync can't copy between two servers"),
            (alias, None) | (None, alias) => alias,
        };

        let mut cmd = Command::new("rsync");
        cmd.arg("-a");
        if !self.fast {
            cmd.arg("-z");
        }
        if self.progress {
            cmd.arg("--progress");
        }
        if let Some(alias) = alias {
            let mut rsh = vec!["ssh".to_string()];
            rsh.extend(ssh::options(alias).iter().map(|o| ssh::quote(o)));
            cmd.arg("-e").arg(rsh.join(" "));
            ssh::apply_password(&mut cmd, alias)?;
        }
        cmd.arg(rsync_location(from, self.from.path()));
        let dest = rsync_location(to, self.to.path());
        // rsync treats a slash-less destination as a new name for a single file.
        cmd.arg(if dest.ends_with('/') || dest.ends_with(':') {
            dest
        } else {
            format!("{dest}/")
        });

        let status = cmd.status().context("failed to start rsync")?;
        if !status.success() {
            bail!("rsync failed: {status}");
        }
        Ok(())
    }
}

fn rsync_location(alias: Option<&Alias>, path: &str) -> String {
    match alias {
        Some(alias) => format!("{}:{path}", alias.host),
        None => path.to_string(),
    }
}

/// Splits a source into tar's `-C` directory and the member to archive.
fn tar_source(path: &str) -> (&str, &str) {
    match path {
        "" | "." => (".", "."),
        "~" | ".." => (path, "."),
        _ if path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..") => (path, "."),
        _ => match path.rsplit_once('/') {
            Some(("", _)) => ("/", &path[1..]),
            Some((dir, name)) => (dir, name),
            None => (".", path),
        },
    }
}

/// Copies through this process in order to count the bytes.
fn pump(mut from: impl Read, mut to: impl Write) -> anyhow::Result<u64> {
    let mut buf = vec![0; 1 << 16];
    let (mut total, start, mut last_report) = (0u64, Instant::now(), Instant::now());
    let result = loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) => break Err(e),
        };
        if let Err(e) = to.write_all(&buf[..n]) {
            break Err(e);
        }
        total += n as u64;
        if last_report.elapsed().as_millis() >= 200 {
            last_report = Instant::now();
            report(total, start);
        }
    };
    report(total, start);
    eprintln!();
    result.context("transfer interrupted")?;
    Ok(total)
}

fn report(total: u64, start: Instant) {
    const MIB: f64 = 1024.0 * 1024.0;
    let mib = total as f64 / MIB;
    let speed = mib / start.elapsed().as_secs_f64().max(0.001);
    eprint!("\r{mib:.1} MiB  {speed:.1} MiB/s   ");
}

fn finish(mut source: Child, mut sink: Child) -> anyhow::Result<()> {
    let sink_status = sink
        .wait()
        .context("failed to wait for the receiving side")?;
    let source_status = source
        .wait()
        .context("failed to wait for the sending side")?;
    // Report the sender first: a failed sender usually fails the receiver too.
    if !source_status.success() {
        bail!("sending side failed: {source_status}");
    }
    if !sink_status.success() {
        bail!("receiving side failed: {sink_status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> PathEntry {
        s.parse().unwrap()
    }

    fn remote(name: &str, path: &str) -> PathEntry {
        PathEntry::Alias(name.into(), path.into())
    }

    #[test]
    fn parses_alias_paths() {
        assert_eq!(parse("my-alias:/root/.."), remote("my-alias", "/root/.."));
        assert_eq!(parse("my-alias:~/x"), remote("my-alias", "~/x"));
        assert_eq!(parse("my-alias:"), remote("my-alias", ""));
        assert_eq!(parse("a:b:c"), remote("a", "b:c"));
    }

    #[test]
    fn parses_local_paths() {
        for local in ["/root/x", "./a:b", "a/b:c", ":x", "plain", ""] {
            assert_eq!(parse(local), PathEntry::System(local.into()), "{local}");
        }
    }

    #[test]
    fn splits_tar_sources() {
        assert_eq!(tar_source("/root/data"), ("/root", "data"));
        assert_eq!(tar_source("/data"), ("/", "data"));
        assert_eq!(tar_source("data"), (".", "data"));
        assert_eq!(tar_source("~/data"), ("~", "data"));
        assert_eq!(tar_source("/root/data/"), ("/root/data/", "."));
        assert_eq!(tar_source("/root/.."), ("/root/..", "."));
        assert_eq!(tar_source(""), (".", "."));
    }

    fn values(candidates: Vec<CompletionCandidate>) -> Vec<String> {
        candidates
            .iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn builds_remote_candidates() {
        let names: Vec<String> = ["root/", "rust.log", "etc/", ".ssh/"]
            .map(String::from)
            .into();
        assert_eq!(
            values(remote_candidates("s", "/r", &names)),
            ["s:/root/", "s:/rust.log"]
        );
        assert_eq!(values(remote_candidates("s", "/.", &names)), ["s:/.ssh/"]);
        assert_eq!(
            values(remote_candidates("s", "a/b/", &names)),
            ["s:a/b/root/", "s:a/b/rust.log", "s:a/b/etc/"]
        );
        assert_eq!(
            values(remote_candidates("s", "/root/..", &[])),
            ["s:/root/../"]
        );
        assert_eq!(values(remote_candidates("s", "~", &[])), ["s:~/"]);
    }

    #[test]
    fn filters_alias_candidates() {
        let mut config = Config::default();
        for name in ["prod", "staging"] {
            config
                .alias
                .insert(name.into(), Alias::from_target("host").unwrap());
        }
        assert_eq!(values(alias_candidates(&config, "pr")), ["prod:"]);
    }
}
