mod diff;
mod editor;
mod parser;
mod prompt;
mod runner;
mod session;
mod shell;
mod snapshot;
mod style;

use std::path::PathBuf;
use std::process::ExitCode;

use anstream::{eprintln, println};
use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::parser::Script;
use crate::shell::Shell;
use crate::style::{FAILURE, MUTED, STEP};

#[derive(Parser)]
#[command(version)]
struct Cli {
    #[arg(long, global = true, value_name = "PATH")]
    shell: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Run {
        #[arg(long, value_name = "DIR", default_value = ".")]
        workspace: PathBuf,
        #[arg(long)]
        no_snapshots: bool,
        #[arg(
            long = "break",
            value_name = "STEP",
            value_delimiter = ',',
            conflicts_with = "no_snapshots"
        )]
        breakpoints: Vec<usize>,
        script: PathBuf,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    Steps {
        script: PathBuf,
    },
}

fn run(cli: Cli) -> Result<i32> {
    let shell = Shell::find(cli.shell)?;
    match cli.command {
        Command::Run {
            workspace,
            no_snapshots,
            breakpoints,
            script,
            args,
        } => {
            let script = Script::load(&shell, &script)?;
            let workspace = (!no_snapshots).then_some(workspace.as_path());
            runner::run(&shell, &script, &args, workspace, &breakpoints)
        }
        Command::Steps { script } => {
            let script = Script::load(&shell, &script)?;
            for step in &script.steps {
                println!(
                    "{STEP}{:>3}{STEP:#}  {MUTED}line {:<4}{MUTED:#} {}",
                    step.index, step.line, step.title
                );
            }
            Ok(0)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("{FAILURE}steprewind:{FAILURE:#} {error:#}");
            ExitCode::from(2)
        }
    }
}
