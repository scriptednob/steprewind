use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use tempfile::TempDir;

use crate::diff::Variables;
use crate::parser::{Script, Step, check_syntax, forward_slashes};
use crate::program::{Outcome, Program, Question};
use crate::shell::Shell;

const PRELUDE: &str = include_str!("scripts/prelude.sh");
const EPILOGUE: &str = include_str!("scripts/epilogue.sh");
const VARIABLES: &str = include_str!("scripts/variables.sh");
const LAUNCHER: &str = r#"__sr_dir=$1; shift; . "$__sr_dir/prelude.sh"; . "$__sr_dir/$__sr_file""#;
const STEP_FOOTER: &str =
    r#"{ __sr_status=$? __sr_exited=0; . "$__sr_dir/epilogue.sh"; } 2>/dev/null"#;
const CLEANUP: &str = "trap - ERR\neval \"$__sr_exit_trap\"\n";

#[derive(Clone)]
pub struct ShellState {
    variables: Vec<u8>,
    options: Option<Vec<u8>>,
}

pub struct Session<'a> {
    shell: &'a Shell,
    script: &'a Script,
    dir: TempDir,
}

impl<'a> Session<'a> {
    pub fn new(shell: &'a Shell, script: &'a Script, args: &[String]) -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("steprewind-").tempdir()?;
        fs::create_dir(dir.path().join("step"))?;
        fs::write(dir.path().join("prelude.sh"), PRELUDE)?;
        fs::write(dir.path().join("epilogue.sh"), EPILOGUE)?;

        let mut state = String::from("set --");
        for arg in args {
            state.push(' ');
            state.push_str(&quote(arg));
        }
        state.push('\n');
        fs::write(dir.path().join("state.sh"), state)?;

        Ok(Self { shell, script, dir })
    }

    fn launch(&self, file: &str) -> Result<i32> {
        let launcher = format!("__sr_file={}; {LAUNCHER}", quote(file));
        let status = self
            .shell
            .command()
            .args(["--noprofile", "--norc", "-c", &launcher])
            .arg(&self.script.name)
            .arg(forward_slashes(self.dir.path()))
            .status()
            .context("cannot start bash")?;
        Ok(status.code().unwrap_or(1))
    }

    fn variables_path(&self) -> PathBuf {
        self.dir.path().join("state.sh")
    }

    fn options_path(&self) -> PathBuf {
        self.dir.path().join("options.sh")
    }
}

impl Program for Session<'_> {
    type State = ShellState;

    fn name(&self) -> &str {
        &self.script.name
    }

    fn state(&self) -> Result<Self::State> {
        let options = match fs::read(self.options_path()) {
            Ok(options) => Some(options),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(ShellState {
            variables: fs::read(self.variables_path())?,
            options,
        })
    }

    fn restore_state(&mut self, state: &ShellState) -> Result<()> {
        fs::write(self.variables_path(), &state.variables)?;
        match &state.options {
            Some(options) => fs::write(self.options_path(), options)?,
            None if self.options_path().exists() => fs::remove_file(self.options_path())?,
            None => {}
        }
        Ok(())
    }

    fn variables(&self, state: &ShellState) -> Result<Variables> {
        fs::write(self.dir.path().join("variables.sh"), VARIABLES)?;
        fs::write(self.dir.path().join("saved.sh"), &state.variables)?;
        let mode = if state.options.is_some() {
            "replace"
        } else {
            "inherit"
        };
        let dir = forward_slashes(self.dir.path());
        let output = self
            .shell
            .command()
            .args(["--noprofile", "--norc"])
            .arg(format!("{dir}/variables.sh"))
            .arg(format!("{dir}/saved.sh"))
            .arg(mode)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .context("cannot start bash")?;
        if !output.status.success() {
            bail!("cannot read the saved variables");
        }
        let output = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<&str> = output.split('\0').collect();
        Ok(fields
            .as_chunks()
            .0
            .iter()
            .map(|[name, declaration]: &[&str; 2]| {
                ((*name).to_owned(), declaration.trim_end().to_owned())
            })
            .collect())
    }

    fn run_step(&mut self, step: &Step) -> Result<Outcome> {
        let result_path = self.dir.path().join("result");
        if result_path.exists() {
            fs::remove_file(&result_path)?;
        }

        let padding = "\n".repeat(step.first_line - 1);
        let source = use_script_name(&step.source);
        let file = format!("step/{}", self.script.file_name);
        fs::write(
            self.dir.path().join(&file),
            format!("{padding}{source}\n{STEP_FOOTER}\n"),
        )?;

        let code = self.launch(&file)?;
        if !result_path.exists() {
            return Ok(Outcome::Replaced { code });
        }
        parse_result(&fs::read_to_string(&result_path)?)
    }

    fn finish(&mut self, code: i32) -> Result<i32> {
        if !self.options_path().exists() {
            return Ok(code);
        }
        fs::write(
            self.dir.path().join("cleanup.sh"),
            format!("{CLEANUP}exit {code}\n"),
        )?;
        self.launch("cleanup.sh")
    }

    fn question(&self, _step: &Step) -> Option<Question> {
        None
    }

    fn check_command(&self, _step: &Step, command: &str) -> Result<()> {
        check_syntax(self.shell, &self.script.file_name, command)
    }

    fn write_commands(&self, steps: &[Step]) -> Result<()> {
        self.script.write_commands(steps)
    }
}

fn parse_result(result: &str) -> Result<Outcome> {
    let fields: Vec<i32> = result
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .context("unexpected step result")?;
    match fields[..] {
        [code, _, 1] => Ok(Outcome::Exited { code }),
        [code, failed, _] => Ok(Outcome::Completed {
            code,
            failed: failed == 1 && code != 0,
        }),
        _ => bail!("unexpected step result: {result}"),
    }
}

fn use_script_name(source: &str) -> String {
    source
        .replace("${BASH_SOURCE[0]", "${0")
        .replace("${BASH_SOURCE}", "${0}")
        .replace("${BASH_SOURCE:-", "${0:-")
        .replace("$BASH_SOURCE", "$0")
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}
