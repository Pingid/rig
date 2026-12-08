use std::{process::Command, str::FromStr};

use anyhow::{Context, bail};
use clap_complete::ArgValueCompleter;

use crate::{Config, cmd::RunTarget, ssh};

/// Forward a local port to a port on an aliased server.
///
/// Opens an SSH tunnel so `localhost:LOCAL` on this machine reaches
/// `localhost:REMOTE` on the server. Runs until interrupted with Ctrl-C.
///
/// # Examples
///
/// ```sh
/// rig tunnel 5432               # localhost:5432 -> server's 5432
/// rig tunnel 8080:3000          # localhost:8080 -> server's 3000
/// rig tunnel -t staging 6379
/// ```
#[derive(Debug, Clone, clap::Args)]
pub struct TunnelCmd {
    /// Server target as `alias` (defaults to the active or sole alias)
    #[arg(short = 't', long = "target", value_name = "ALIAS", add = ArgValueCompleter::new(crate::cmd::complete_target))]
    pub target: Option<RunTarget>,
    /// Port to forward, as `PORT` or `LOCAL:REMOTE`
    #[arg(value_name = "PORT|LOCAL:REMOTE")]
    pub ports: PortPair,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortPair {
    pub local: u16,
    pub remote: u16,
}

impl FromStr for PortPair {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let port = |p: &str| {
            p.parse::<u16>()
                .ok()
                .filter(|&p| p != 0)
                .ok_or_else(|| format!("`{p}` is not a port number (1-65535)"))
        };
        match s.split_once(':') {
            Some((local, remote)) => Ok(PortPair {
                local: port(local)?,
                remote: port(remote)?,
            }),
            None => {
                let p = port(s)?;
                Ok(PortPair {
                    local: p,
                    remote: p,
                })
            }
        }
    }
}

impl TunnelCmd {
    pub fn run(&self, global_target: Option<&RunTarget>) -> anyhow::Result<()> {
        let config = Config::load()?;
        let (alias, _) = config.resolve_target(self.target.as_ref().or(global_target))?;
        let PortPair { local, remote } = self.ports;

        let mut cmd = Command::new("ssh");
        cmd.args(ssh::options(alias))
            .args(["-N", "-L", &format!("{local}:localhost:{remote}")]);
        ssh::apply_password(&mut cmd, alias)?;
        cmd.arg(&alias.host);

        eprintln!(
            "forwarding localhost:{local} -> {}:{remote} (Ctrl-C to stop)",
            alias.target()
        );
        let status = cmd.status().context("failed to start ssh")?;
        if !status.success() {
            bail!("tunnel closed: {status}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_port_pairs() {
        assert_eq!(
            "5432".parse::<PortPair>(),
            Ok(PortPair {
                local: 5432,
                remote: 5432
            })
        );
        assert_eq!(
            "8080:3000".parse::<PortPair>(),
            Ok(PortPair {
                local: 8080,
                remote: 3000
            })
        );
        for bad in ["", "0", "x", "70000", "80:", ":80", "1:2:3"] {
            assert!(bad.parse::<PortPair>().is_err(), "{bad}");
        }
    }
}
