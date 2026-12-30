mod action;
mod diff;
mod editor;
mod expression;
mod job;
mod parser;
mod program;
mod prompt;
mod runner;
mod session;
mod shell;
mod snapshot;
mod spinner;
mod style;
mod workflow;
mod yaml;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anstream::{eprintln, println};
use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};

use crate::job::JobSession;
use crate::parser::{Script, Step};
use crate::runner::Options;
use crate::session::Session;
use crate::shell::Shell;
use crate::style::{FAILURE, MUTED, NOTICE, STEP};
use crate::workflow::{Job, Workflow};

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
        #[command(flatten)]
        choice: JobChoice,
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
        #[arg(long)]
        no_snapshots: bool,
        #[arg(long, conflicts_with = "no_snapshots")]
        keep: bool,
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
        #[command(flatten)]
        choice: JobChoice,
        script: PathBuf,
    },
    Gc {
        #[arg(long, value_name = "DIR", default_value = ".")]
        workspace: PathBuf,
    },
}

#[derive(Args)]
struct JobChoice {
    #[arg(long, value_name = "ID")]
    job: Option<String>,
    #[arg(long, value_name = "KEY=VALUE", value_parser = parse_pair)]
    matrix: Vec<(String, String)>,
}

impl JobChoice {
    fn load(&self, shell: &Shell, workflow: &Workflow, workspace: &Path) -> Result<Job> {
        workflow.job(shell, self.job.as_deref(), &self.matrix, workspace)
    }

    fn check_unused(&self) -> Result<()> {
        if self.job.is_some() || !self.matrix.is_empty() {
            bail!("--job and --matrix are for workflow files");
        }
        Ok(())
    }
}

fn parse_pair(text: &str) -> Result<(String, String), String> {
    text.split_once('=')
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| "expected KEY=VALUE".to_owned())
}

fn print_steps(steps: &[Step]) {
    for step in steps {
        println!(
            "{STEP}{:>3}{STEP:#}  {MUTED}line {:<4}{MUTED:#} {}",
            step.index, step.line, step.title
        );
    }
}

fn run(cli: Cli) -> Result<i32> {
    let find_shell = || Shell::find(cli.shell);
    match cli.command {
        Command::Run {
            choice,
            workspace,
            no_snapshots,
            keep,
            breakpoints,
            script,
            args,
        } => {
            let shell = find_shell()?;
            let options = |workspace: PathBuf| Options {
                workspace: (!no_snapshots).then_some(workspace),
                breakpoints,
                keep,
            };
            if Workflow::is_workflow(&script) {
                if !args.is_empty() {
                    bail!("a workflow takes no arguments");
                }
                let workflow = Workflow::load(&script)?;
                let workspace = workspace.unwrap_or_else(|| workflow.root());
                let workspace = std::path::absolute(workspace)?;
                let job = choice.load(&shell, &workflow, &workspace)?;
                let steps = workflow.steps(&job)?;
                let session = JobSession::new(&shell, &workflow, job, &workspace)?;
                return runner::run(&shell, session, steps, options(workspace));
            }
            choice.check_unused()?;
            let script = Script::load(&shell, &script)?;
            let session = Session::new(&shell, &script, &args)?;
            let workspace = workspace.unwrap_or_else(|| PathBuf::from("."));
            runner::run(&shell, session, script.steps.clone(), options(workspace))
        }
        Command::Steps { choice, script } => {
            let shell = find_shell()?;
            if Workflow::is_workflow(&script) {
                let workflow = Workflow::load(&script)?;
                let job = choice.load(&shell, &workflow, &workflow.root())?;
                print_steps(&workflow.steps(&job)?);
                return Ok(0);
            }
            choice.check_unused()?;
            print_steps(&Script::load(&shell, &script)?.steps);
            Ok(0)
        }
        Command::Gc { workspace } => {
            let cleanup = spinner::show("removing saved runs", || {
                snapshot::remove_saved_runs(&workspace)
            })?;
            match cleanup.removed {
                0 => println!("no saved runs to remove"),
                1 => println!("removed 1 saved run"),
                count => println!("removed {count} saved runs"),
            }
            if cleanup.in_use > 0 {
                println!("{NOTICE}left {} still running{NOTICE:#}", cleanup.in_use);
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
