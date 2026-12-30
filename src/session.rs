use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::Stdio;
use std::thread;
use std::time::Duration;

use anstream::eprintln;
use anyhow::{Context, Result, bail};
use tempfile::TempDir;

use crate::diff::Variables;
use crate::parser::{Script, Step, check_syntax, forward_slashes};
use crate::program::{Outcome, Program, Question};
use crate::shell::Shell;
use crate::style::NOTICE;

const PRELUDE: &str = include_str!("scripts/prelude.sh");
const EPILOGUE: &str = include_str!("scripts/epilogue.sh");
const JOBS: &str = include_str!("scripts/jobs.sh");
const VARIABLES: &str = include_str!("scripts/variables.sh");
const LAUNCHER: &str = r#"__sr_dir=$1; shift; . "$__sr_dir/prelude.sh"; "#;
const STEP_FOOTER: &str = r#"{ __sr_status=$? __sr_pipe="${PIPESTATUS[@]}" __sr_last=$_ __sr_exited=0; \builtin . "$__sr_dir/epilogue.sh"; } 2>/dev/null"#;
const LAST_JOB: &str = "${__sr_job[${!:-0}]:-${!:-}}";
const CLEANUP: &str = "\\builtin trap - ERR\n\\builtin eval \"$__sr_exit_trap\"\n";

#[derive(Clone)]
pub struct ShellState {
    variables: Vec<u8>,
    options: Option<Vec<u8>>,
    start: String,
    redirects: String,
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
        fs::write(dir.path().join("jobs.sh"), JOBS)?;
        fs::write(dir.path().join("start"), "")?;
        fs::write(dir.path().join("exec.sh"), "")?;
        fs::create_dir(dir.path().join("job"))?;

        let mut state = String::from("set --");
        for arg in args {
            state.push(' ');
            state.push_str(&quote(arg));
        }
        state.push('\n');
        fs::write(dir.path().join("state.sh"), state)?;

        Ok(Self { shell, script, dir })
    }

    fn launch(&self, file: &str, start: &str) -> Result<Option<i32>> {
        let lingering = self.dir.path().join("lingering");
        if lingering.exists() {
            fs::remove_file(&lingering)?;
        }
        let launcher = format!(
            "{LAUNCHER}{start} \\builtin . \"$__sr_dir\"/{}",
            quote(file)
        );
        let mut child = self
            .shell
            .command()
            .args(["--noprofile", "--norc", "-c", &launcher])
            .arg(&self.script.name)
            .arg(forward_slashes(self.dir.path()))
            .spawn()
            .context("cannot start bash")?;
        let mut delay = Duration::from_millis(1);
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status.code().unwrap_or(1)));
            }
            if lingering.exists() {
                return Ok(None);
            }
            thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_millis(10));
        }
    }

    fn save_exec(&self, command: &str) -> Result<()> {
        let sets_limit = command.starts_with("ulimit ") && command.split_whitespace().count() > 2;
        if !sets_limit && !command.starts_with("exec ") {
            return Ok(());
        }
        if let Some(repeated) = repeat_exec(command) {
            let earlier = fs::read_to_string(self.exec_path())?;
            fs::write(self.exec_path(), format!("{earlier}{repeated}\n"))?;
        } else {
            eprintln!("{NOTICE}steprewind can't keep this open after this step{NOTICE:#}");
        }
        Ok(())
    }

    fn exec_path(&self) -> PathBuf {
        self.dir.path().join("exec.sh")
    }

    fn start(&self) -> Result<String> {
        Ok(String::from_utf8_lossy(&fs::read(self.start_path())?).into_owned())
    }

    fn start_path(&self) -> PathBuf {
        self.dir.path().join("start")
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
            start: self.start()?,
            redirects: fs::read_to_string(self.exec_path())?,
        })
    }

    fn restore_state(&mut self, state: &ShellState) -> Result<()> {
        fs::write(self.variables_path(), &state.variables)?;
        fs::write(self.start_path(), &state.start)?;
        fs::write(self.exec_path(), &state.redirects)?;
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
        let source = adapt(&step.source, &step.command());
        let file = format!("step/{}", self.script.file_name);
        fs::write(
            self.dir.path().join(&file),
            format!("{padding}{source}\n{STEP_FOOTER}\n"),
        )?;

        let start = self.start()?;
        let code = self.launch(&file, &start)?;
        if !result_path.exists() {
            return Ok(Outcome::Replaced {
                code: code.unwrap_or(1),
            });
        }
        let outcome = parse_result(&fs::read_to_string(&result_path)?)?;
        if matches!(outcome, Outcome::Completed { failed: false, .. }) {
            self.save_exec(&step.command())?;
        }
        Ok(outcome)
    }

    fn finish(&mut self, code: i32) -> Result<i32> {
        if !self.options_path().exists() {
            return Ok(code);
        }
        fs::write(
            self.dir.path().join("cleanup.sh"),
            format!("{CLEANUP}\\builtin exit {code}\n"),
        )?;
        Ok(self.launch("cleanup.sh", "")?.unwrap_or(code))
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

fn adapt(source: &str, command: &str) -> String {
    let quoted_heredoc = ["<<'", "<<-'", "<<\"", "<<-\"", "<<\\", "<< '", "<< \""]
        .iter()
        .any(|start| source.contains(start));
    if quoted_heredoc {
        return source.to_owned();
    }
    if command.starts_with("trap ") {
        return replace_names(source);
    }

    let mut adapted = String::new();
    let mut plain = String::new();
    let mut chars = source.chars().peekable();
    let mut in_double = false;
    let mut previous = '\n';
    while let Some(char) = chars.next() {
        match char {
            '\\' => {
                plain.push(char);
                plain.extend(chars.next());
            }
            '\'' if !in_double => {
                adapted.push_str(&replace_names(&plain));
                plain.clear();
                adapted.push(char);
                while let Some(quoted) = chars.next() {
                    adapted.push(quoted);
                    if quoted == '\\' && previous == '$' {
                        adapted.extend(chars.next());
                    } else if quoted == '\'' {
                        break;
                    }
                }
            }
            '#' if !in_double && previous.is_whitespace() => {
                plain.push(char);
                while let Some(comment) = chars.next_if(|&next| next != '\n') {
                    plain.push(comment);
                }
            }
            _ => {
                in_double ^= char == '"';
                plain.push(char);
            }
        }
        previous = char;
    }
    adapted + &replace_names(&plain)
}

fn replace_names(source: &str) -> String {
    let source = source
        .replace("$!", LAST_JOB)
        .replace("(return 0 2>/dev/null)", "(exit 1)")
        .replace("(return 2>/dev/null)", "(exit 1)")
        .replace("${BASH_SOURCE[0]", "${0")
        .replace("${BASH_SOURCE}", "${0}")
        .replace("${BASH_SOURCE:-", "${0:-")
        .replace("$BASH_SOURCE", "$0");
    if source.contains("kill") {
        source
    } else {
        source.replace("$$", "${__sr_pid:-$$}")
    }
}

fn repeat_exec(command: &str) -> Option<String> {
    if ["$(", "`", "&>", "<(", "\n"]
        .iter()
        .any(|part| command.contains(part))
    {
        return None;
    }
    let command = command.replace(">|", ">").replace(">(tee ", ">(tee -a ");
    let chars: Vec<char> = command.chars().collect();
    let mut repeated = String::new();
    for (index, &char) in chars.iter().enumerate() {
        let next = chars.get(index + 1);
        repeated.push(char);
        if char == '<' && next != Some(&'&') {
            return None;
        }
        if char == '>'
            && !matches!(next, Some('>' | '&' | '('))
            && (index == 0 || chars[index - 1] != '>')
        {
            repeated.push('>');
        }
    }
    Some(repeated)
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_appends() {
        for (command, expected) in [
            ("exec > log", Some("exec >> log")),
            ("exec 3>>a 2>&1", Some("exec 3>>a 2>&1")),
            ("exec > >(tee log) 2>&1", Some("exec >> >(tee -a log) 2>&1")),
            ("exec 3>&-", Some("exec 3>&-")),
            ("exec 4< file", None),
            ("exec > \"$(date).log\"", None),
        ] {
            assert_eq!(repeat_exec(command).as_deref(), expected, "{command}");
        }
    }

    #[test]
    fn quotes_stay() {
        for source in ["perl -e 'die $!'", "echo $'it\\'s $!'", "cat <<'E'\n$$\nE"] {
            assert_eq!(adapt(source, source), source);
        }
        assert_eq!(
            adapt("# it's\nx=$!", "x=$!"),
            format!("# it's\nx={LAST_JOB}")
        );
    }
}
