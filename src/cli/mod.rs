use clap::{Parser, Subcommand};
use clap_complete::{ArgValueCompleter, engine::SubcommandCandidates};

use crate::cmd;

mod config;
pub use config::*;
pub mod shells;

/// Work with your servers through short aliases.
///
/// Aliases are read from the nearest `rig.toml` walking up from the current
/// directory, falling back to `~/.config/rig/rig.toml`.
///
/// Use `rig : <cmd...>` to execute a command on the active/sole server, or
/// `rig <alias>:[dir] <cmd...>` to target a specific alias and working
/// directory. When multiple aliases are configured, select a default via
/// `rig use <alias[:dir]>`.
///
/// # Examples
///
/// ```sh
/// # Register a server alias and set a default target
/// rig alias add prod root@81.17.99.215:2222 -i ~/.ssh/id_ed25519
/// rig use prod:/var/www
///
/// # Run commands on the active/sole server (`:`), or target a specific alias[:workdir]
/// rig : ls -la
/// rig prod: systemctl status caddy
/// rig prod:/var/www ./deploy.sh
///
/// # Open an interactive remote shell or TUI
/// rig prod:
/// rig -i
/// rig -i prod: htop
///
/// # Copy files between local paths and servers
/// rig cp ./data prod:/root/backups
/// rig cp prod:~/logs/ ./logs --progress
///
/// # Forward a local port to the server
/// rig tunnel 5432
///
/// # Enable TAB completion for aliases, remote paths, and remote commands
/// source <(COMPLETE=zsh rig)      # ~/.zshrc
/// source <(COMPLETE=bash rig)     # ~/.bashrc
/// COMPLETE=fish rig | source      # ~/.config/fish/config.fish
/// ```
#[derive(Parser)]
#[command(
    name = "rig",
    version,
    arg_required_else_help = true,
    add = SubcommandCandidates::new(cmd::complete_external_subcommand),
)]
pub struct Cli {
    /// Print verbose diagnostic output
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Server target as `alias` or `alias:workdir` (defaults to the active or sole alias)
    #[arg(short = 't', long = "target", value_name = "ALIAS[:DIR]", add = ArgValueCompleter::new(cmd::complete_target))]
    pub target: Option<cmd::RunTarget>,

    /// Allocate a TTY for interactive programs, or open a remote login shell if no command is given
    #[arg(short = 'i', long = "interactive")]
    pub interactive: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Add, list, select, or remove server aliases.
    ///
    /// # Examples
    ///
    /// ```sh
    /// rig alias add prod root@81.17.99.215:2222 -i ~/.ssh/id_ed25519
    /// rig alias add staging deploy@staging.example.com
    /// rig alias list
    /// rig alias use prod:/var/www
    /// rig alias remove staging
    /// ```
    Alias {
        #[command(subcommand)]
        commands: cmd::AliasCmd,
    },
    Cp(cmd::CpCmd),
    Run(cmd::RunCmd),
    Tunnel(cmd::TunnelCmd),
    /// Set or show the default `alias[:workdir]` used when no target is specified.
    ///
    /// With no arguments, prints the currently active target. With `ALIAS` or
    /// `ALIAS:DIR`, saves it as `default` in `rig.toml`.
    ///
    /// # Examples
    ///
    /// ```sh
    /// rig use                 # show the active target
    /// rig use prod            # set default alias to prod
    /// rig use prod:/var/www   # set default alias and working directory
    /// ```
    Use {
        /// Server target as `alias` or `alias:workdir`
        #[arg(value_name = "ALIAS[:DIR]", add = ArgValueCompleter::new(cmd::complete_target))]
        target: Option<cmd::RunTarget>,
    },
    #[command(external_subcommand)]
    External(Vec<String>),
}
