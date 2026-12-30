use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail};

use crate::shell::Shell;

const SPLIT_SCRIPT: &str = include_str!("scripts/split.sh");

#[derive(Clone)]
pub struct Step {
    pub index: usize,
    pub line: usize,
    pub first_line: usize,
    pub last_line: usize,
    pub title: String,
    pub source: String,
    pub is_editable: bool,
}

impl Step {
    pub fn command(&self) -> String {
        let lines: Vec<&str> = self.source.split('\n').collect();
        lines[self.line - self.first_line..].join("\n")
    }

    pub fn set_command(&mut self, command: &str) {
        let mut lines: Vec<&str> = self.source.split('\n').collect();
        lines.truncate(self.line - self.first_line);
        lines.push(command);
        self.source = lines.join("\n");
        self.title = title(command);
    }
}

pub struct Script {
    path: PathBuf,
    original: String,
    pub name: String,
    pub file_name: String,
    pub steps: Vec<Step>,
}

impl Script {
    pub fn load(shell: &Shell, path: &Path) -> Result<Self> {
        let original =
            fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        let source = original.replace("\r\n", "\n");
        let file_name = path
            .file_name()
            .context("script path has no file name")?
            .to_string_lossy()
            .into_owned();

        check_syntax(shell, &file_name, &source)?;
        let ends = find_step_ends(shell, &source)?;

        Ok(Self {
            path: std::path::absolute(path)?,
            original,
            name: forward_slashes(path),
            file_name,
            steps: build_steps(&source, &ends),
        })
    }

    pub fn write_commands(&self, steps: &[Step]) -> Result<()> {
        let current = fs::read_to_string(&self.path)
            .with_context(|| format!("cannot read {}", self.path.display()))?;
        if current != self.original {
            bail!("{} changed during the run, so it was not saved", self.name);
        }

        let mut lines: Vec<String> = current.split_inclusive('\n').map(String::from).collect();
        for step in steps.iter().rev() {
            let replaced = step.line - 1..step.last_line;
            let newline = if lines[step.line - 1].ends_with("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let mut command = step.command().replace('\n', newline);
            if lines[step.last_line - 1].ends_with('\n') {
                command.push_str(newline);
            }
            lines.splice(replaced, [command]);
        }
        fs::write(&self.path, lines.concat())
            .with_context(|| format!("cannot write {}", self.path.display()))
    }
}

pub fn forward_slashes(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    }
}

pub fn check_syntax(shell: &Shell, file_name: &str, source: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join(file_name), source)?;
    let status = shell
        .command()
        .args(["--noprofile", "--norc", "-O", "extglob", "-n", "--"])
        .arg(file_name)
        .current_dir(dir.path())
        .status()
        .context("cannot start bash")?;
    if !status.success() {
        bail!("{file_name} has a syntax error");
    }
    Ok(())
}

fn find_step_ends(shell: &Shell, source: &str) -> Result<Vec<usize>> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("split.sh"), SPLIT_SCRIPT)?;
    let mut child = shell
        .command()
        .args(["--noprofile", "--norc", "split.sh"])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot start bash")?;

    let mut stdin = child.stdin.take().context("cannot write to bash")?;
    let input = source.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let output = child.wait_with_output()?;
    writer.join().expect("writer thread panicked")?;
    if !output.status.success() {
        bail!("cannot split the script into steps");
    }

    String::from_utf8(output.stdout)?
        .lines()
        .map(|line| line.trim().parse().context("unexpected output from bash"))
        .collect()
}

fn build_steps(source: &str, ends: &[usize]) -> Vec<Step> {
    let lines: Vec<&str> = source.lines().collect();
    let mut start = 0;
    let mut steps = Vec::with_capacity(ends.len());
    for (index, &end) in ends.iter().enumerate() {
        let body = &lines[start..end];
        let offset = body.iter().position(|line| is_code(line)).unwrap_or(0);
        steps.push(Step {
            index: index + 1,
            line: start + offset + 1,
            first_line: start + 1,
            last_line: end,
            title: title(body[offset]),
            source: body.join("\n"),
            is_editable: true,
        });
        start = end;
    }
    steps
}

fn title(command: &str) -> String {
    command.lines().next().unwrap_or_default().trim().to_owned()
}

fn is_code(line: &str) -> bool {
    let line = line.trim_start();
    !line.is_empty() && !line.starts_with('#')
}
