use anyhow::{Context, bail};

use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    io::Write as _,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const FILE_NAME: &str = "rig.toml";

// No `Debug` on these on purpose: `Alias` can hold a password.
#[derive(Debug, Default, Clone, facet::Facet)]
pub struct Config {
    /// Default alias (or alias:workdir) for running commands
    #[facet(default, skip_serializing_if = Option::is_none)]
    pub default: Option<String>,
    /// Remote server alias map
    #[facet(default)]
    pub alias: BTreeMap<String, Alias>,
}

#[derive(Debug, Default, Clone, PartialEq, facet::Facet)]
pub struct Alias {
    pub host: String,
    #[facet(default, skip_serializing_if = Option::is_none)]
    pub user: Option<String>,
    #[facet(default, skip_serializing_if = Option::is_none)]
    pub port: Option<u16>,
    #[facet(default, skip_serializing_if = Option::is_none)]
    pub password: Option<String>,
    #[facet(default, skip_serializing_if = Option::is_none)]
    pub key_file: Option<String>,
}

impl Alias {
    /// Parses `[user@]host[:port]`.
    pub fn from_target(target: &str) -> anyhow::Result<Self> {
        let (user, rest) = match target.split_once('@') {
            Some((user, rest)) => (Some(user.to_string()), rest),
            None => (None, target),
        };
        let (host, port) = match rest.split_once(':') {
            Some((host, port)) => {
                let port = port
                    .parse()
                    .with_context(|| format!("invalid port in `{target}`"))?;
                (host, Some(port))
            }
            None => (rest, None),
        };
        if host.is_empty() || host.starts_with('-') || user.as_deref() == Some("") {
            bail!("invalid target `{target}`, expected [user@]host[:port]");
        }
        Ok(Alias {
            host: host.to_string(),
            user,
            port,
            ..Default::default()
        })
    }

    /// `user@host:port`, for display. Never includes credentials.
    pub fn target(&self) -> String {
        let mut out = String::new();
        if let Some(user) = &self.user {
            let _ = write!(out, "{user}@");
        }
        out.push_str(&self.host);
        if let Some(port) = self.port {
            let _ = write!(out, ":{port}");
        }
        out
    }
}

/// Names must survive the `name:path` syntax, so no `:`, `/` or whitespace.
pub fn validate_name(name: &str) -> anyhow::Result<()> {
    let bad = |c: char| c == ':' || c == '/' || c.is_whitespace();
    if name.is_empty() || name.starts_with('-') || name.contains(bad) {
        bail!("invalid alias name `{name}`: can't contain `:`, `/` or spaces");
    }
    Ok(())
}

impl Config {
    /// The nearest `rig.toml` walking up from the current directory, else the
    /// global file (which may not exist yet).
    pub fn locate() -> anyhow::Result<PathBuf> {
        let cwd = env::current_dir().context("failed to read current directory")?;
        Ok(find_upwards(&cwd).unwrap_or(global_path()?))
    }

    pub fn load() -> anyhow::Result<Self> {
        Self::read(&Self::locate()?)
    }

    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let contents = match fs::read(path) {
            Ok(contents) => contents,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("failed to read {}", path.display())),
        };
        facet_toml::from_slice(&contents)
            .with_context(|| format!("failed to parse config at {}", path.display()))
    }

    /// Replaces the file atomically, readable only by the owner.
    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        let dir = path.parent().context("config path has no parent")?;
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
        // Write through a symlink (e.g. dotfiles) rather than replacing it.
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());

        let contents = crate::util::toml_pretty::to_string(self).map_err(|e| {
            println!("facet_toml::to_string {:?}", e);
            e
        })?;
        // let contents = self.to_toml();
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        let result = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut file| file.write_all(contents.as_bytes()))
            .and_then(|()| fs::rename(&tmp, &path));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.with_context(|| format!("failed to write {}", path.display()))
    }

    pub fn alias(&self, name: &str) -> anyhow::Result<&Alias> {
        self.alias.get(name).with_context(|| {
            let known = self.alias.keys().cloned().collect::<Vec<_>>().join(", ");
            format!(
                "unknown alias `{name}` (configured: {}). For a local path containing `:`, write ./{name}:...",
                if known.is_empty() { "none" } else { &known }
            )
        })
    }

    /// Resolves the target (`alias` or `alias:workdir`): uses `explicit` when the
    /// alias name is non-empty, else `self.default`, else the sole configured alias.
    /// An explicit `:workdir` overrides the default's working directory.
    pub fn resolve_target<'a>(
        &'a self,
        explicit: Option<&'a crate::cmd::RunTarget>,
    ) -> anyhow::Result<(&'a Alias, Option<&'a str>)> {
        let explicit_dir = explicit.and_then(|t| t.workdir.as_deref());
        if let Some(t) = explicit.filter(|t| !t.alias.is_empty()) {
            let alias = self.alias(&t.alias)?;
            return Ok((alias, explicit_dir));
        }
        if let Some(def) = &self.default {
            let (name, def_dir) = match def.split_once(':') {
                Some((a, d)) => (a, (!d.is_empty()).then_some(d)),
                None => (def.as_str(), None),
            };
            let alias = self.alias(name)?;
            return Ok((alias, explicit_dir.or(def_dir)));
        }
        match self.alias.len() {
            0 => bail!(
                "no aliases configured. Add one with: rig alias add <name> [user@]host[:port]"
            ),
            1 => {
                let (_, alias) = self.alias.iter().next().unwrap();
                Ok((alias, explicit_dir))
            }
            _ => {
                let known = self.alias.keys().cloned().collect::<Vec<_>>().join(", ");
                bail!(
                    "multiple aliases configured ({known}); select a default with `rig use <alias>` or specify `<alias>:`"
                )
            }
        }
    }
}

fn find_upwards(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|dir| dir.join(FILE_NAME))
        .find(|path| path.is_file())
}

fn global_path() -> anyhow::Result<PathBuf> {
    let base = match env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").context("HOME is not set")?).join(".config"),
    };
    Ok(base.join("rig").join(FILE_NAME))
}
