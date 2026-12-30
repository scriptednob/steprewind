use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anstream::eprintln;
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use tempfile::TempDir;

use crate::action::{self, Action, Reference};
use crate::diff::Variables;
use crate::expression::{Scope, blank_expressions, find_key, is_true, to_text};
use crate::parser::{Step, check_syntax, forward_slashes};
use crate::program::{Outcome, Program, Question};
use crate::shell::Shell;
use crate::spinner;
use crate::style::{FAILURE, MUTED, NOTICE};
use crate::workflow::{Job, JobStep, Task, Workflow, find_names, object};

const COMMAND_FILES: [&str; 5] = ["ENV", "PATH", "OUTPUT", "STATE", "STEP_SUMMARY"];
const MAX_DEPTH: usize = 10;
const OUTPUT_GRACE: Duration = Duration::from_millis(500);

type Env = BTreeMap<String, String>;

#[derive(Clone)]
struct Cleanup {
    title: String,
    script: PathBuf,
    condition: Option<Value>,
    env: Env,
}

#[derive(Clone)]
pub struct JobState {
    env: Env,
    paths: Vec<String>,
    steps: Map<String, Value>,
    cleanups: Vec<Cleanup>,
}

#[derive(Default)]
struct Frame {
    env: Env,
    steps: Map<String, Value>,
    inputs: Option<Map<String, Value>>,
    action_path: String,
    has_failed: bool,
    depth: usize,
}

#[derive(Default)]
struct Effects {
    outputs: Map<String, Value>,
    state: Env,
}

pub struct JobSession<'a> {
    shell: &'a Shell,
    workflow: &'a Workflow,
    job: Job,
    workspace: PathBuf,
    dir: TempDir,
    state: JobState,
}

impl<'a> JobSession<'a> {
    pub fn new(
        shell: &'a Shell,
        workflow: &'a Workflow,
        mut job: Job,
        workspace: &Path,
    ) -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("steprewind-").tempdir()?;
        for name in ["temp", "tools", "actions"] {
            fs::create_dir(dir.path().join(name))?;
        }
        fs::write(dir.path().join("event.json"), "{}")?;

        let system = match env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            _ => "Linux",
        };
        let architecture = match env::consts::ARCH {
            "aarch64" => "ARM64",
            "x86_64" => "X64",
            "x86" => "X86",
            _ => "ARM",
        };
        job.contexts.insert(
            "runner".to_owned(),
            json!({
                "os": system,
                "arch": architecture,
                "name": "steprewind",
                "environment": "self-hosted",
                "temp": dir.path().join("temp"),
                "tool_cache": dir.path().join("tools"),
            }),
        );

        let mut session = Self {
            shell,
            workflow,
            job,
            workspace: workspace.to_path_buf(),
            dir,
            state: JobState {
                env: Env::new(),
                paths: Vec::new(),
                steps: Map::new(),
                cleanups: Vec::new(),
            },
        };
        for level in session.job.env.clone() {
            let values =
                session.expand_env(&level, &session.scope(&Frame::default(), &Env::new()))?;
            session.state.env.extend(values);
        }
        Ok(session)
    }

    fn scope(&self, frame: &Frame, env: &Env) -> Scope {
        let mut contexts = self.job.contexts.clone();
        let mut all_env = self.state.env.clone();
        all_env.extend(frame.env.clone());
        all_env.extend(env.clone());
        contexts.insert("env".to_owned(), json!(all_env));
        contexts.insert("steps".to_owned(), frame.steps.clone().into());
        if let Some(inputs) = &frame.inputs {
            contexts.insert("inputs".to_owned(), inputs.clone().into());
        }
        contexts["github"]["action_path"] = json!(frame.action_path);
        let status = if frame.has_failed {
            "failure"
        } else {
            "success"
        };
        contexts["job"]["status"] = json!(status);
        Scope {
            contexts,
            has_failed: frame.has_failed,
        }
    }

    fn expand_env(&self, env: &Map<String, Value>, scope: &Scope) -> Result<Env> {
        env.iter()
            .map(|(name, value)| Ok((name.clone(), to_text(&scope.expand_value(value)?))))
            .collect()
    }

    fn run(&mut self, step: &JobStep, frame: &mut Frame) -> Result<i32> {
        let step_env = self.expand_env(&step.env, &self.scope(frame, &Env::new()))?;
        let scope = self.scope(frame, &step_env);
        if !scope.is_met(step.condition.as_ref(), "success()")? {
            eprintln!("  {MUTED}skipped because of its if: check{MUTED:#}");
            record(frame, step, Map::new(), "skipped", "skipped");
            return Ok(0);
        }

        let mut effects = Effects::default();
        let result = match &step.task {
            Task::Run {
                script,
                shell,
                directory,
            } => self.run_script(
                &scope,
                script,
                shell.as_deref(),
                directory.as_deref(),
                frame,
                &step_env,
                &mut effects,
            ),
            Task::Uses { action, inputs } => {
                self.run_action(&scope, action, inputs, step, frame, &step_env, &mut effects)
            }
        };
        let code = result.unwrap_or_else(|error| {
            eprintln!("{FAILURE}{error:#}{FAILURE:#}");
            1
        });

        let may_fail = is_true(&scope.expand_value(&step.continue_on_error)?);
        let outcome = if code == 0 { "success" } else { "failure" };
        let conclusion = if may_fail { "success" } else { outcome };
        record(frame, step, effects.outputs, outcome, conclusion);
        if code != 0 && may_fail {
            eprintln!(
                "{NOTICE}exit code {code}, carrying on because of continue-on-error{NOTICE:#}"
            );
            return Ok(0);
        }
        Ok(code)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_script(
        &mut self,
        scope: &Scope,
        script: &str,
        shell: Option<&str>,
        directory: Option<&str>,
        frame: &Frame,
        env: &Env,
        effects: &mut Effects,
    ) -> Result<i32> {
        let is_action = frame.depth > 0;
        if is_action && shell.is_none() {
            bail!("a run step in an action needs a shell");
        }
        let default = |value: &Option<String>| value.clone().filter(|_| !is_action);
        let shell = shell
            .map(str::to_owned)
            .or_else(|| default(&self.job.shell))
            .map(|shell| scope.expand(&shell))
            .transpose()?;
        let directory = directory
            .map(str::to_owned)
            .or_else(|| default(&self.job.directory))
            .map(|directory| scope.expand(&directory))
            .transpose()?
            .unwrap_or_default();

        let mut command = self.script_command(shell.as_deref(), &scope.expand(script)?)?;
        let directory = self.workspace.join(directory);
        if !directory.is_dir() {
            bail!("no such folder: {}", directory.display());
        }
        command.current_dir(directory);
        self.launch(command, frame, env, effects)
    }

    fn script_command(&self, shell: Option<&str>, script: &str) -> Result<Command> {
        let write = |extension: &str, content: String| -> Result<PathBuf> {
            let path = self.dir.path().join(format!("step{extension}"));
            fs::write(&path, content)?;
            Ok(path)
        };
        let shell = match shell {
            Some(shell) => shell,
            None if self.job.is_for_windows => "pwsh",
            None => "bash -e {0}",
        };
        Ok(match shell {
            "bash" | "bash -e {0}" => {
                let path = write(".sh", format!("{script}\n"))?;
                let mut command = self.shell.command();
                if shell == "bash" {
                    command.args(["--noprofile", "--norc", "-eo", "pipefail"]);
                } else {
                    command.arg("-e");
                }
                command.arg(forward_slashes(&path));
                command
            }
            "sh" => {
                let path = write(".sh", format!("{script}\n"))?;
                let mut command = self.tool("sh")?;
                command.arg("-e").arg(forward_slashes(&path));
                command
            }
            "pwsh" | "powershell" => {
                let path = write(
                    ".ps1",
                    format!(
                        "\u{feff}$ErrorActionPreference = 'stop'\n{script}\nif ((Test-Path -LiteralPath variable:\\LASTEXITCODE)) {{ exit $LASTEXITCODE }}\n"
                    ),
                )?;
                let mut command = match self.tool(shell) {
                    Err(_) if cfg!(windows) => self.tool("powershell")?,
                    command => command?,
                };
                if cfg!(windows) {
                    command.args(["-ExecutionPolicy", "Bypass"]);
                }
                command.arg("-command").arg(format!(
                    ". '{}'",
                    path.to_string_lossy().replace('\'', "''")
                ));
                command
            }
            "cmd" => cmd_command(&write(
                ".cmd",
                format!("@echo off\n{script}\n").replace('\n', "\r\n"),
            )?)?,
            "python" => {
                let path = write(".py", script.to_owned())?;
                let mut command = self.tool("python").or_else(|_| self.tool("python3"))?;
                command.arg(path);
                command
            }
            custom => {
                let path = write("", format!("{script}\n"))?;
                let mut words = custom.split_whitespace();
                let program = words.next().context("the shell is empty")?;
                if !custom.contains("{0}") {
                    bail!("{custom} is not a known shell");
                }
                let mut command = if program == "bash" {
                    self.shell.command()
                } else {
                    self.tool(program)?
                };
                command.args(words.map(|word| word.replace("{0}", &forward_slashes(&path))));
                command
            }
        })
    }

    fn tool(&self, name: &str) -> Result<Command> {
        let path = self.search_path()?;
        let extensions: &[&str] = if cfg!(windows) {
            &[".exe", ".cmd", ".bat"]
        } else {
            &[""]
        };
        let program = env::split_paths(&path)
            .flat_map(|dir| {
                extensions
                    .iter()
                    .map(move |extension| dir.join(format!("{name}{extension}")))
            })
            .find(|program| program.is_file())
            .with_context(|| format!("{name} is not installed"))?;
        Ok(Command::new(program))
    }

    fn search_path(&self) -> Result<OsString> {
        let base = self
            .state
            .env
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
            .map_or_else(|| self.shell.search_path(), |(_, path)| path.into());
        let dirs = self
            .state
            .paths
            .iter()
            .rev()
            .map(PathBuf::from)
            .chain(env::split_paths(&base));
        Ok(env::join_paths(dirs)?)
    }

    fn launch(
        &mut self,
        mut command: Command,
        frame: &Frame,
        env: &Env,
        effects: &mut Effects,
    ) -> Result<i32> {
        let files = self.dir.path().join("files");
        fs::create_dir_all(&files)?;
        for name in COMMAND_FILES {
            fs::write(files.join(name), "")?;
            command.env(format!("GITHUB_{name}"), files.join(name));
        }

        let github = &self.job.contexts["github"];
        for name in [
            "actor",
            "api_url",
            "base_ref",
            "event_name",
            "graphql_url",
            "head_ref",
            "job",
            "ref",
            "ref_name",
            "ref_type",
            "repository",
            "repository_owner",
            "run_attempt",
            "run_id",
            "run_number",
            "server_url",
            "sha",
            "triggering_actor",
            "workflow",
            "workspace",
        ] {
            command.env(
                format!("GITHUB_{}", name.to_uppercase()),
                to_text(&github[name]),
            );
        }
        for (name, value) in object(self.job.contexts.get("runner")) {
            command.env(format!("RUNNER_{}", name.to_uppercase()), to_text(&value));
        }
        command
            .envs([("CI", "true"), ("GITHUB_ACTIONS", "true")])
            .env("GITHUB_EVENT_PATH", self.dir.path().join("event.json"))
            .envs(&self.state.env)
            .envs(&frame.env)
            .envs(env)
            .env("PATH", self.search_path()?)
            .stdin(Stdio::null());
        if !frame.action_path.is_empty() {
            command.env("GITHUB_ACTION_PATH", &frame.action_path);
        }

        let code = self.wait(command, effects)?;
        for (name, value) in read_pairs(&files.join("ENV"))? {
            self.state.env.insert(name, value);
        }
        let paths = read_text(&files.join("PATH"))?;
        self.state.paths.extend(
            paths
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned),
        );
        for (name, value) in read_pairs(&files.join("OUTPUT"))? {
            effects.outputs.insert(name, value.into());
        }
        effects.state.extend(read_pairs(&files.join("STATE"))?);
        Ok(code)
    }

    fn wait(&self, mut command: Command, effects: &mut Effects) -> Result<i32> {
        let mut child = command
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot start {}", command.get_program().display()))?;
        let output = child.stdout.take().context("cannot read the output")?;
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            let mut line = Vec::new();
            while reader
                .read_until(b'\n', &mut line)
                .is_ok_and(|read| read > 0)
            {
                if let Some(message) = print_line(&line) {
                    let _ = sender.send(message);
                }
                line.clear();
            }
        });

        let status = child.wait()?;
        while let Ok(message) = receiver.recv_timeout(OUTPUT_GRACE) {
            match message {
                Message::Output(name, value) => {
                    effects.outputs.insert(name, value.into());
                }
                Message::State(name, value) => {
                    effects.state.insert(name, value);
                }
            }
        }
        Ok(status.code().unwrap_or(1))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_action(
        &mut self,
        scope: &Scope,
        name: &str,
        given: &Map<String, Value>,
        step: &JobStep,
        frame: &Frame,
        env: &Env,
        effects: &mut Effects,
    ) -> Result<i32> {
        if frame.depth >= MAX_DEPTH {
            bail!("{name} is nested too deeply");
        }
        let reference = Reference::parse(name)?;
        if reference.needs_github() {
            eprintln!("  {NOTICE}skipped, {name} only works on GitHub's servers{NOTICE:#}");
            return Ok(0);
        }
        if reference.replaces_installed_python() {
            eprintln!(
                "  {NOTICE}skipped, {name} can replace the Python on this PC, so yours is used instead{NOTICE:#}"
            );
            return Ok(0);
        }
        let given = object(Some(&scope.expand_value(&given.clone().into())?));
        if reference.is_checkout() {
            return self.check_out(&given);
        }

        let (directory, repository, version) = match reference {
            Reference::Docker => bail!("{name} runs in Docker, which steprewind cannot do"),
            Reference::Local(path) => (self.workspace.join(path), String::new(), String::new()),
            Reference::Remote {
                repository,
                directory,
                version,
            } => {
                let root = self.fetch(&repository, &version)?;
                (root.join(directory), repository, version)
            }
        };
        let action = Action::load(directory)?;

        let mut inputs = Map::new();
        for (name, input) in object(action.data.get("inputs")) {
            let value = match (find_key(&given, &name), input.get("default")) {
                (Some(value), _) => to_text(value),
                (None, Some(default)) => to_text(&scope.expand_value(default)?),
                (None, None) => String::new(),
            };
            inputs.insert(name, value.into());
        }

        let runs = &action.data["runs"];
        let using = to_text(&runs["using"]);
        if using == "composite" {
            return self.run_composite(&action, inputs, frame, env, effects);
        }
        if !using.starts_with("node") {
            bail!("{name} runs in Docker, which steprewind cannot do");
        }

        for (name, value) in given {
            if find_key(&inputs, &name).is_none() {
                inputs.insert(name, to_text(&value).into());
            }
        }
        let mut action_env = env.clone();
        action_env.extend(inputs.iter().map(|(name, value)| {
            let name = name.replace(' ', "_").to_uppercase();
            (format!("INPUT_{name}"), to_text(value))
        }));
        action_env.insert("GITHUB_ACTION_REPOSITORY".to_owned(), repository);
        action_env.insert("GITHUB_ACTION_REF".to_owned(), version);

        let script = |key: &str| {
            runs.get(key)
                .map(|path| action.directory.join(to_text(path)))
        };
        let mut code = 0;
        if let Some(pre) = script("pre")
            && scope.is_met(runs.get("pre-if"), "always()")?
        {
            code = self.run_node(&pre, frame, &action_env, effects)?;
        }
        if code == 0 {
            let main = script("main").with_context(|| format!("{name} has nothing to run"))?;
            let mut main_env = action_env.clone();
            add_state(&mut main_env, &effects.state);
            code = self.run_node(&main, frame, &main_env, effects)?;
        }
        if let Some(post) = script("post") {
            add_state(&mut action_env, &effects.state);
            let mut cleanup_env = frame.env.clone();
            cleanup_env.extend(action_env);
            self.state.cleanups.push(Cleanup {
                title: step.title(),
                script: post,
                condition: runs.get("post-if").cloned(),
                env: cleanup_env,
            });
        }
        Ok(code)
    }

    fn run_node(
        &mut self,
        script: &Path,
        frame: &Frame,
        env: &Env,
        effects: &mut Effects,
    ) -> Result<i32> {
        let mut command = self.shell.tool("node");
        command.arg(script).current_dir(&self.workspace);
        self.launch(command, frame, env, effects)
            .context("this action needs Node.js")
    }

    fn run_composite(
        &mut self,
        action: &Action,
        inputs: Map<String, Value>,
        parent: &Frame,
        env: &Env,
        effects: &mut Effects,
    ) -> Result<i32> {
        let mut frame = Frame {
            env: parent.env.clone(),
            inputs: Some(inputs),
            action_path: action.directory.to_string_lossy().into_owned(),
            depth: parent.depth + 1,
            ..Frame::default()
        };
        frame.env.extend(env.clone());

        let steps = action.data["runs"]["steps"]
            .as_array()
            .context("the action has no steps")?;
        let mut last_code = 0;
        for step in steps {
            let step = JobStep::parse(step)?;
            let title = step.title();
            let title = self
                .scope(&frame, &Env::new())
                .expand(&title)
                .unwrap_or(title);
            eprintln!("  {MUTED}> {title}{MUTED:#}");
            let code = self.run(&step, &mut frame)?;
            if code != 0 {
                frame.has_failed = true;
                last_code = code;
            }
        }

        let scope = self.scope(&frame, &Env::new());
        for (name, output) in object(action.data.get("outputs")) {
            let value = scope.expand_value(&output["value"])?;
            effects.outputs.insert(name, to_text(&value).into());
        }
        Ok(last_code)
    }

    fn downloads(&self) -> Vec<(usize, &str)> {
        self.job
            .steps
            .iter()
            .enumerate()
            .filter_map(|(index, step)| match &step.task {
                Task::Uses { action, .. } => Some((index + 1, action.as_str())),
                Task::Run { .. } => None,
            })
            .filter(|(_, name)| Reference::parse(name).is_ok_and(|action| action.is_downloaded()))
            .collect()
    }

    fn fetch(&self, repository: &str, version: &str) -> Result<PathBuf> {
        let target = self
            .dir
            .path()
            .join("actions")
            .join(repository)
            .join(version.replace('/', "_"));
        if !target.exists() {
            let result = self.download(repository, version, &target);
            if result.is_err() {
                let _ = fs::remove_dir_all(&target);
            }
            result?;
        }
        Ok(target)
    }

    fn download(&self, repository: &str, version: &str, target: &Path) -> Result<()> {
        let url = self.url(repository);
        spinner::show(&format!("downloading {repository}"), || {
            action::download(self.shell, &url, version, target)
        })?;
        eprintln!("  {MUTED}downloaded {repository}@{version}{MUTED:#}");
        Ok(())
    }

    fn url(&self, repository: &str) -> String {
        let server = to_text(&self.job.contexts["github"]["server_url"]);
        format!("{}/{repository}", server.trim_end_matches('/'))
    }

    fn check_out(&self, inputs: &Map<String, Value>) -> Result<i32> {
        let input = |name: &str| {
            find_key(inputs, name)
                .map(to_text)
                .filter(|value| !value.is_empty())
        };
        let own = to_text(&self.job.contexts["github"]["repository"]);
        let repository = input("repository").unwrap_or_else(|| own.clone());
        let path = input("path").filter(|path| path != ".");
        let Some(path) = path else {
            if repository != own {
                bail!("cannot check out {repository} over your own files");
            }
            eprintln!("  {MUTED}skipped, your files are already here{MUTED:#}");
            return Ok(0);
        };

        let target = self.workspace.join(&path);
        let is_inside = Path::new(&path)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
        if !is_inside {
            bail!("cannot check out into {path}, it is outside the workspace");
        }
        if target.exists() && fs::read_dir(&target)?.next().is_some() {
            bail!("cannot check out into {path}, it is not empty");
        }
        let version = input("ref").unwrap_or_else(|| "HEAD".to_owned());
        if version.starts_with('-') || repository.starts_with('-') {
            bail!("cannot check out {repository} at {version}");
        }
        self.download(&repository, &version, &target)?;
        Ok(0)
    }
}

impl Program for JobSession<'_> {
    type State = JobState;

    fn name(&self) -> &str {
        &self.workflow.name
    }

    fn state(&self) -> Result<JobState> {
        Ok(self.state.clone())
    }

    fn restore_state(&mut self, state: &JobState) -> Result<()> {
        self.state = state.clone();
        Ok(())
    }

    fn variables(&self, state: &JobState) -> Result<Variables> {
        let show = |value: &str| format!("={value:?}");
        let mut variables: Variables = state
            .env
            .iter()
            .map(|(name, value)| (name.clone(), show(value)))
            .collect();
        if !state.paths.is_empty() {
            variables.insert("GITHUB_PATH".to_owned(), show(&state.paths.join(" ")));
        }
        for (id, step) in &state.steps {
            for (name, value) in object(step.get("outputs")) {
                variables.insert(format!("steps.{id}.outputs.{name}"), show(&to_text(&value)));
            }
        }
        Ok(variables)
    }

    fn question(&self, step: &Step) -> Option<Question> {
        let job_step = self.job.steps.get(step.index - 1)?;
        let mut text = step.source.clone();
        text.push_str(&json!(job_step.env).to_string());
        if let Task::Uses { inputs, .. } = &job_step.task {
            text.push_str(&json!(inputs).to_string());
        }
        if step.index == 1 {
            text.push_str(&json!(self.job.env).to_string());
        }
        let mut reasons: Vec<String> = self
            .job
            .warning
            .clone()
            .filter(|_| step.index == 1)
            .into_iter()
            .collect();
        let mut is_risky = !reasons.is_empty();
        let downloads = self.downloads();
        if downloads
            .first()
            .is_some_and(|(index, _)| *index == step.index)
        {
            let names: Vec<String> = downloads
                .iter()
                .map(|(_, name)| format!("  {name}\n"))
                .collect();
            reasons.push(format!(
                "this job downloads and runs code from GitHub:\n{}it can install things on your PC, and rewinding will not undo that",
                names.concat()
            ));
        }
        let secrets: Vec<String> = find_names(&text, "secrets")
            .into_iter()
            .filter(|name| name != "GITHUB_TOKEN")
            .collect();
        if !secrets.is_empty() {
            is_risky = true;
            reasons.push(format!(
                "step {} uses the secret {}",
                step.index,
                secrets.join(", ")
            ));
        }
        (!reasons.is_empty()).then(|| Question {
            text: reasons.join("\n"),
            default: !is_risky,
        })
    }

    fn run_step(&mut self, step: &Step) -> Result<Outcome> {
        let mut job_step = self.job.steps[step.index - 1].clone();
        if let Task::Run { script, .. } = &mut job_step.task {
            script.clone_from(&step.source);
        }
        let mut frame = Frame {
            steps: self.state.steps.clone(),
            ..Frame::default()
        };
        let code = self.run(&job_step, &mut frame).unwrap_or_else(|error| {
            eprintln!("{FAILURE}{error:#}{FAILURE:#}");
            1
        });
        self.state.steps = frame.steps;
        Ok(Outcome::Completed {
            code,
            failed: code != 0,
        })
    }

    fn finish(&mut self, code: i32) -> Result<i32> {
        let mut last_code = code;
        while let Some(cleanup) = self.state.cleanups.pop() {
            let frame = Frame {
                steps: self.state.steps.clone(),
                has_failed: last_code != 0,
                ..Frame::default()
            };
            let scope = self.scope(&frame, &cleanup.env);
            if !scope.is_met(cleanup.condition.as_ref(), "always()")? {
                continue;
            }
            eprintln!("{MUTED}cleaning up after {}{MUTED:#}", cleanup.title);
            let result = self.run_node(
                &cleanup.script,
                &frame,
                &cleanup.env,
                &mut Effects::default(),
            );
            let code = result.unwrap_or_else(|error| {
                eprintln!("{FAILURE}{error:#}{FAILURE:#}");
                1
            });
            if code != 0 && last_code == 0 {
                last_code = code;
            }
        }
        Ok(last_code)
    }

    fn check_command(&self, step: &Step, command: &str) -> Result<()> {
        let Some(JobStep {
            task: Task::Run { shell, .. },
            ..
        }) = self.job.steps.get(step.index - 1)
        else {
            return Ok(());
        };
        let is_bash = match shell.as_ref().or(self.job.shell.as_ref()) {
            Some(shell) => shell == "bash" || shell == "sh",
            None => !self.job.is_for_windows,
        };
        if is_bash {
            check_syntax(self.shell, "step.sh", &blank_expressions(command))?;
        }
        Ok(())
    }

    fn write_commands(&self, steps: &[Step]) -> Result<()> {
        self.workflow.write_commands(&self.job.id, steps)
    }
}

enum Message {
    Output(String, String),
    State(String, String),
}

fn record(
    frame: &mut Frame,
    step: &JobStep,
    outputs: Map<String, Value>,
    outcome: &str,
    conclusion: &str,
) {
    if let Some(id) = &step.id {
        frame.steps.insert(
            id.clone(),
            json!({"outputs": outputs, "outcome": outcome, "conclusion": conclusion}),
        );
    }
}

fn add_state(env: &mut Env, state: &Env) {
    env.extend(
        state
            .iter()
            .map(|(name, value)| (format!("STATE_{name}"), value.clone())),
    );
}

fn print_line(line: &[u8]) -> Option<Message> {
    let text = String::from_utf8_lossy(line);
    if text.starts_with("##[add-matcher]") || text.starts_with("##[remove-matcher") {
        return None;
    }
    let Some((command, value)) = text
        .trim()
        .strip_prefix("::")
        .and_then(|rest| rest.split_once("::"))
    else {
        let mut output = std::io::stdout().lock();
        let _ = output.write_all(line).and_then(|()| output.flush());
        return None;
    };

    let (name, properties) = command.split_once(' ').unwrap_or((command, ""));
    let value = unescape(value);
    let property = properties
        .split(',')
        .find_map(|property| property.strip_prefix("name="))
        .map(unescape);
    match (name, property) {
        ("set-output", Some(name)) => return Some(Message::Output(name, value)),
        ("save-state", Some(name)) => return Some(Message::State(name, value)),
        ("error", _) => eprintln!("{FAILURE}error:{FAILURE:#} {value}"),
        ("warning", _) => eprintln!("{NOTICE}warning:{NOTICE:#} {value}"),
        ("notice", _) => eprintln!("{MUTED}notice:{MUTED:#} {value}"),
        ("group", _) => eprintln!("{MUTED}{value}{MUTED:#}"),
        _ => {}
    }
    None
}

fn unescape(text: &str) -> String {
    text.replace("%0D", "\r")
        .replace("%0A", "\n")
        .replace("%3A", ":")
        .replace("%2C", ",")
        .replace("%25", "%")
}

fn read_text(path: &Path) -> Result<String> {
    let bytes = fs::read(path)?;
    let is_utf16 = bytes.starts_with(&[0xff, 0xfe]) || (bytes.len() > 1 && bytes[1] == 0);
    if !is_utf16 {
        return Ok(String::from_utf8_lossy(&bytes)
            .trim_start_matches('\u{feff}')
            .to_owned());
    }
    let units: Vec<u16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    Ok(String::from_utf16_lossy(&units)
        .trim_start_matches('\u{feff}')
        .to_owned())
}

fn read_pairs(path: &Path) -> Result<Vec<(String, String)>> {
    let text = read_text(path)?;
    let mut pairs = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        let equals = line.find('=').unwrap_or(line.len());
        match line.find("<<").filter(|&position| position < equals) {
            Some(position) => {
                let (name, delimiter) = (&line[..position], &line[position + 2..]);
                let mut value = Vec::new();
                loop {
                    let line = lines
                        .next()
                        .with_context(|| format!("{name} has no closing {delimiter}"))?;
                    if line == delimiter {
                        break;
                    }
                    value.push(line);
                }
                pairs.push((name.to_owned(), value.join("\n")));
            }
            None => {
                let (name, value) = line
                    .split_once('=')
                    .with_context(|| format!("expected name=value but found {line}"))?;
                pairs.push((name.to_owned(), value.to_owned()));
            }
        }
    }
    Ok(pairs)
}

#[cfg(windows)]
fn cmd_command(path: &Path) -> Result<Command> {
    use std::os::windows::process::CommandExt;

    let program = env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
    let mut command = Command::new(program);
    command.raw_arg(format!(
        "/D /E:ON /V:OFF /S /C \"CALL \"{}\"\"",
        path.display()
    ));
    Ok(command)
}

#[cfg(not(windows))]
fn cmd_command(_path: &Path) -> Result<Command> {
    bail!("cmd only exists on Windows")
}
