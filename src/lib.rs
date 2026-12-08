use clap::{CommandFactory, Parser};
use clap_complete::CompleteEnv;

mod ssh;
mod util;

mod cli;
use cli::*;

mod cmd;
use cmd::*;

pub fn init_cli() -> anyhow::Result<()> {
    // ssh re-invokes this binary to fetch a password; answer before touching clap.
    ssh::answer_askpass();

    // Answers `COMPLETE=<shell> rig` and exits; no-op for normal runs.
    CompleteEnv::with_factory(Cli::command)
        .shells(cli::shells::SHELLS)
        .complete();

    let c = Cli::parse();

    if c.verbose {
        println!("Verbose mode enabled");
    }

    match c.command {
        Some(Commands::Alias { commands }) => run_alias(commands),
        Some(Commands::Cp(args)) => args.run(),
        Some(Commands::Run(args)) => args.run(c.target.as_ref(), c.interactive),
        Some(Commands::Tunnel(args)) => args.run(c.target.as_ref()),
        Some(Commands::Use { target }) => run_use(target),
        Some(Commands::External(command)) => {
            if command.first().is_some_and(|s| is_shorthand_target(s)) {
                RunCmd {
                    target: None,
                    interactive: c.interactive,
                    command,
                }
                .run(c.target.as_ref(), c.interactive)
            } else {
                let sub = command.first().map(String::as_str).unwrap_or_default();
                Cli::command()
                    .error(
                        clap::error::ErrorKind::InvalidSubcommand,
                        format!(
                            "unrecognized subcommand '{sub}'\n\n  tip: to run on a server, use 'rig : {sub}' or 'rig <alias>: {sub}'"
                        ),
                    )
                    .exit();
            }
        }
        None if c.interactive => RunCmd {
            target: None,
            interactive: true,
            command: vec![],
        }
        .run(c.target.as_ref(), true),
        None => {
            Cli::command().print_help()?;
            Ok(())
        }
    }
}
