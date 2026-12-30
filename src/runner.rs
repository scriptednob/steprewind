use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

use anstream::eprintln;
use anstyle::Style;
use anyhow::{Result, bail};

use crate::diff;
use crate::editor;
use crate::parser::{Script, Step, check_syntax};
use crate::prompt::{Action, Prompt};
use crate::session::{Outcome, Session, ShellState};
use crate::shell::Shell;
use crate::snapshot::{Snapshot, Workspace};
use crate::style::{FAILURE, MUTED, NOTICE, STEP, SUCCESS, TITLE};

struct Checkpoint {
    files: Snapshot,
    state: ShellState,
}

struct Runner<'a> {
    shell: &'a Shell,
    script: &'a Script,
    steps: Vec<Step>,
    edited: BTreeSet<usize>,
    skipped: BTreeSet<usize>,
    prompt: Prompt,
    session: Session<'a>,
    workspace: Option<Workspace>,
    breakpoints: BTreeSet<usize>,
    is_resumed: bool,
    checkpoints: Vec<Checkpoint>,
    after_failure: Option<Checkpoint>,
    next: usize,
}

pub fn run(
    shell: &Shell,
    script: &Script,
    args: &[String],
    workspace: Option<&Path>,
    breakpoints: &[usize],
    keep: bool,
) -> Result<i32> {
    let total = script.steps.len();
    if let Some(number) = breakpoints
        .iter()
        .find(|&&number| number == 0 || number > total)
    {
        bail!("cannot break at step {number}, choose a step from 1 to {total}");
    }
    let mut runner = Runner {
        shell,
        script,
        steps: script.steps.clone(),
        edited: BTreeSet::new(),
        skipped: BTreeSet::new(),
        prompt: Prompt::new()?,
        session: Session::new(shell, script, args)?,
        workspace: workspace.map(Workspace::open).transpose()?,
        breakpoints: breakpoints.iter().copied().collect(),
        is_resumed: false,
        checkpoints: Vec::new(),
        after_failure: None,
        next: 0,
    };
    let code = runner.run()?;
    if keep {
        runner.keep_snapshots()?;
    }
    runner.offer_to_save()?;
    Ok(code)
}

impl Runner<'_> {
    fn run(&mut self) -> Result<i32> {
        let total = self.steps.len();
        let mut last_code = 0;

        while let Some(step) = self.steps.get(self.next).cloned() {
            self.save_checkpoint()?;
            let was_resumed = std::mem::take(&mut self.is_resumed);
            if !was_resumed && self.breakpoints.contains(&step.index) {
                eprintln!(
                    "\n{NOTICE}stopped before step {}/{total}{NOTICE:#}\n  {MUTED}{}:{}:{MUTED:#} {}",
                    step.index, self.script.name, step.line, step.title
                );
                if self.pause(false)? {
                    continue;
                }
                return self.session.run_exit_trap(1);
            }
            eprintln!(
                "{STEP}[{}/{total}]{STEP:#} {TITLE}{}{TITLE:#}",
                step.index, step.title
            );
            let started = Instant::now();
            let outcome = self.session.run_step(&step)?;
            let elapsed = started.elapsed().as_secs_f64();

            let (code, stopped) = match outcome {
                Outcome::Completed { code, failed } => (code, failed),
                Outcome::Exited { code } | Outcome::Replaced { code } => (code, true),
            };
            last_code = code;
            if !stopped {
                self.next += 1;
                continue;
            }

            if code != 0 {
                eprintln!(
                    "\n{FAILURE}step {}/{total} failed with exit code {code}{FAILURE:#} after {elapsed:.1}s",
                    step.index
                );
                eprintln!(
                    "  {MUTED}{}:{}:{MUTED:#} {}",
                    self.script.name, step.line, step.title
                );
                if self.pause(true)? {
                    continue;
                }
            }
            return match outcome {
                Outcome::Replaced { .. } => Ok(code),
                _ => self.session.run_exit_trap(code),
            };
        }

        let code = self.session.run_exit_trap(last_code)?;
        if code == 0 && self.skipped.is_empty() {
            eprintln!("\n{SUCCESS}all {total} steps finished{SUCCESS:#}");
        } else if code == 0 {
            let skipped = self.skipped.len();
            eprintln!("\n{NOTICE}finished, {skipped} failed and skipped{NOTICE:#}");
        }
        Ok(code)
    }

    fn save_checkpoint(&mut self) -> Result<()> {
        let Some(workspace) = &mut self.workspace else {
            return Ok(());
        };
        let started = Instant::now();
        let files = workspace.save()?;
        if self.checkpoints.is_empty() {
            eprintln!(
                "{MUTED}saved {} files ({:.1} MB) from {} in {:.1}s{MUTED:#}",
                files.file_count(),
                files.size() as f64 / 1e6,
                workspace.root().display(),
                started.elapsed().as_secs_f64()
            );
        }
        self.after_failure = None;
        self.checkpoints.truncate(self.next);
        self.checkpoints.push(Checkpoint {
            files,
            state: self.session.state()?,
        });
        Ok(())
    }

    fn pause(&mut self, mut has_failed: bool) -> Result<bool> {
        let Some(workspace) = &mut self.workspace else {
            return Ok(false);
        };
        if has_failed {
            self.after_failure = Some(Checkpoint {
                files: workspace.mark()?,
                state: self.session.state()?,
            });
        }
        eprintln!("type {STEP}:help{STEP:#} to see what you can do");

        loop {
            match self.prompt.read_action(self.next + 1)? {
                Action::Steps => self.print_steps(),
                Action::Diff(number) => {
                    if let Err(error) = self.print_diff(number) {
                        eprintln!("{FAILURE}{error:#}{FAILURE:#}");
                    }
                }
                Action::Rewind(number) => {
                    if self.try_rewind(number) {
                        has_failed = false;
                    }
                }
                Action::Retry => {
                    if self.try_rewind(self.next + 1) {
                        self.is_resumed = true;
                        return Ok(true);
                    }
                }
                Action::Edit => {
                    if self.edit_step()? && self.try_rewind(self.next + 1) {
                        self.is_resumed = true;
                        return Ok(true);
                    }
                }
                Action::Continue(breakpoints) => {
                    if let Err(error) = self.add_breakpoints(&breakpoints) {
                        eprintln!("{FAILURE}{error:#}{FAILURE:#}");
                        continue;
                    }
                    self.keep_edits()?;
                    self.is_resumed = !has_failed;
                    if has_failed {
                        self.skipped.insert(self.next);
                        self.next += 1;
                    }
                    return Ok(true);
                }
                Action::Quit => return Ok(false),
            }
        }
    }

    fn add_breakpoints(&mut self, breakpoints: &[usize]) -> Result<()> {
        let first = self.next + 2;
        let total = self.steps.len();
        if let Some(number) = breakpoints
            .iter()
            .find(|&&number| number < first || number > total)
        {
            if first > total {
                bail!("cannot break at step {number}, this is the last step");
            }
            bail!("cannot break at step {number}, choose a step from {first} to {total}");
        }
        self.breakpoints.extend(breakpoints);
        Ok(())
    }

    fn edit_step(&mut self) -> Result<bool> {
        let step = &mut self.steps[self.next];
        let command = step.command();
        let edited = if command.contains('\n') {
            editor::edit(self.shell, &mut self.prompt, &command)
        } else {
            self.prompt.edit_line(&command)
        };
        let edited = match edited {
            Ok(edited) => edited,
            Err(error) => {
                eprintln!("{FAILURE}{error:#}{FAILURE:#}");
                return Ok(false);
            }
        };
        let edited = edited.trim_end();
        if edited.trim().is_empty() || edited == command {
            eprintln!("{NOTICE}step {} was not changed{NOTICE:#}", step.index);
            return Ok(false);
        }
        if let Err(error) = check_syntax(self.shell, &self.script.file_name, edited) {
            eprintln!(
                "{FAILURE}{error:#}{FAILURE:#}, step {} was not changed",
                step.index
            );
            return Ok(false);
        }
        step.set_command(edited);
        self.edited.insert(self.next);
        Ok(true)
    }

    fn keep_snapshots(&self) -> Result<()> {
        let Some(workspace) = &self.workspace else {
            return Ok(());
        };
        let snapshots: Vec<&Snapshot> = self
            .checkpoints
            .iter()
            .map(|checkpoint| &checkpoint.files)
            .collect();
        eprintln!("\n{MUTED}keeping snapshots, this can take a while in a big folder{MUTED:#}");
        let path = workspace.keep(&snapshots)?;
        eprintln!(
            "{SUCCESS}kept the files from before each step in {}{SUCCESS:#}\n{MUTED}remove them with steprewind gc{MUTED:#}",
            path.display()
        );
        Ok(())
    }

    fn offer_to_save(&mut self) -> Result<()> {
        if self.edited.is_empty() {
            return Ok(());
        }
        let steps: Vec<Step> = self
            .edited
            .iter()
            .map(|&position| self.steps[position].clone())
            .collect();
        eprintln!("\n{TITLE}you edited:{TITLE:#}");
        for step in &steps {
            eprintln!("  {MUTED}line {}:{MUTED:#} {}", step.line, step.title);
        }
        if !self
            .prompt
            .confirm(&format!("save to {}?", self.script.name))?
        {
            return Ok(());
        }
        match self.script.write_commands(&steps) {
            Ok(()) => eprintln!("{SUCCESS}saved {}{SUCCESS:#}", self.script.name),
            Err(error) => eprintln!("{FAILURE}{error:#}{FAILURE:#}"),
        }
        Ok(())
    }

    fn try_rewind(&mut self, number: usize) -> bool {
        match self.rewind(number) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("{FAILURE}{error:#}{FAILURE:#}");
                false
            }
        }
    }

    fn rewind(&mut self, number: usize) -> Result<()> {
        if number == 0 || number > self.checkpoints.len() {
            bail!("choose a step from 1 to {}", self.checkpoints.len());
        }
        self.keep_edits()?;
        let Some(workspace) = &mut self.workspace else {
            bail!("snapshots are turned off");
        };

        let started = Instant::now();
        let checkpoint = &self.checkpoints[number - 1];
        let changed = workspace.restore(&checkpoint.files)?;
        self.session.restore_state(&checkpoint.state)?;
        self.next = number - 1;
        self.skipped.retain(|&position| position < number - 1);
        eprintln!(
            "{SUCCESS}back to before step {number}{SUCCESS:#}, {changed} paths restored in {:.1}s",
            started.elapsed().as_secs_f64()
        );
        Ok(())
    }

    fn keep_edits(&mut self) -> Result<()> {
        let Some(workspace) = &mut self.workspace else {
            return Ok(());
        };
        let snapshots = self
            .checkpoints
            .iter_mut()
            .chain(&mut self.after_failure)
            .map(|checkpoint| &mut checkpoint.files);
        for path in workspace.adopt_edits(snapshots)? {
            eprintln!(
                "{NOTICE}keeping your change to {}{NOTICE:#}",
                path.display()
            );
        }
        Ok(())
    }

    fn print_diff(&self, number: Option<usize>) -> Result<()> {
        let finished = self.checkpoints.len() - usize::from(self.after_failure.is_none());
        if finished == 0 {
            bail!("no step has run yet");
        }
        let number = number.unwrap_or_else(|| finished.min(self.next + 1));
        if number == 0 || number > finished {
            bail!("choose a step from 1 to {finished}");
        }

        let before = &self.checkpoints[number - 1];
        let Some(after) = self.checkpoints.get(number).or(self.after_failure.as_ref()) else {
            bail!("step {number} has not run yet");
        };
        let files = before.files.changes(&after.files);
        let old = self.session.variables(&before.state)?;
        let new = self.session.variables(&after.state)?;

        eprintln!(
            "{STEP}step {number}/{}{STEP:#} {TITLE}{}{TITLE:#}",
            self.steps.len(),
            self.steps[number - 1].title
        );
        let has_files = !files.is_empty();
        diff::print_files(files.into_iter());
        if !diff::print_variables(&old, &new) && !has_files {
            eprintln!("  {MUTED}no files or variables changed{MUTED:#}");
        }
        Ok(())
    }

    fn print_steps(&self) {
        for (position, step) in self.steps.iter().enumerate() {
            let (marker, style) = if position == self.next {
                ('>', TITLE)
            } else {
                (' ', Style::new())
            };
            eprintln!(
                "{SUCCESS}{marker}{SUCCESS:#}{STEP}{:>3}{STEP:#}  {MUTED}line {:<4}{MUTED:#} {style}{}{style:#}",
                step.index, step.line, step.title
            );
        }
    }
}
