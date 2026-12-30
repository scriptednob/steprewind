use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anstream::eprintln;
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

use crate::expression::{Scope, find_key, to_text};
use crate::parser::{Step, forward_slashes};
use crate::shell::Shell;
use crate::style::{MUTED, NOTICE};
use crate::yaml::{self, Spot};

const UNSUPPORTED_JOB_KEYS: [&str; 3] = ["uses", "container", "services"];

#[derive(Clone)]
pub enum Task {
    Run {
        script: String,
        shell: Option<String>,
        directory: Option<String>,
    },
    Uses {
        action: String,
        inputs: Map<String, Value>,
    },
}

#[derive(Clone)]
pub struct JobStep {
    pub id: Option<String>,
    pub name: Option<String>,
    pub condition: Option<Value>,
    pub env: Map<String, Value>,
    pub continue_on_error: Value,
    pub task: Task,
}

impl JobStep {
    pub fn parse(value: &Value) -> Result<Self> {
        let text = |name: &str| {
            value
                .get(name)
                .filter(|value| !value.is_null())
                .map(to_text)
        };
        let task = match (text("run"), text("uses")) {
            (Some(script), None) => Task::Run {
                script,
                shell: text("shell"),
                directory: text("working-directory"),
            },
            (None, Some(action)) => Task::Uses {
                action,
                inputs: object(value.get("with")),
            },
            _ => bail!("a step needs either run or uses"),
        };
        Ok(Self {
            id: text("id"),
            name: text("name"),
            condition: value.get("if").cloned(),
            env: object(value.get("env")),
            continue_on_error: value.get("continue-on-error").cloned().unwrap_or_default(),
            task,
        })
    }

    pub fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| match &self.task {
            Task::Run { script, .. } => script.lines().next().unwrap_or_default().to_owned(),
            Task::Uses { action, .. } => action.clone(),
        })
    }
}

pub struct Job {
    pub id: String,
    pub is_for_windows: bool,
    pub env: Vec<Map<String, Value>>,
    pub contexts: Map<String, Value>,
    pub shell: Option<String>,
    pub directory: Option<String>,
    pub steps: Vec<JobStep>,
    pub warning: Option<String>,
}

pub struct Workflow {
    path: PathBuf,
    original: String,
    data: Value,
    pub name: String,
}

impl Workflow {
    pub fn is_workflow(path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| extension == "yml" || extension == "yaml")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let original =
            fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        let name = forward_slashes(path);
        let data = yaml::parse(&original.replace("\r\n", "\n"))
            .with_context(|| format!("cannot read {name}"))?;
        if !data["jobs"].is_object() {
            bail!("{name} has no jobs");
        }
        Ok(Self {
            path: std::path::absolute(path)?,
            original,
            data,
            name,
        })
    }

    pub fn root(&self) -> PathBuf {
        self.path
            .ancestors()
            .find(|path| path.ends_with(".github"))
            .and_then(Path::parent)
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }

    pub fn job(
        &self,
        shell: &Shell,
        requested: Option<&str>,
        matrix: &[(String, String)],
        workspace: &Path,
    ) -> Result<Job> {
        let (id, job) = self.choose_job(requested)?;
        for key in UNSUPPORTED_JOB_KEYS {
            if job.get(key).is_some() {
                bail!("job {id} uses {key:?}, which steprewind cannot run");
            }
        }

        let mut contexts = self.contexts(shell, &id, workspace);
        contexts.insert("strategy".to_owned(), object(job.get("strategy")).into());
        let (values, runs_on) = choose_matrix(job, &contexts, matrix)?;
        if !values.is_empty() {
            let values: Vec<String> = values
                .iter()
                .map(|(key, value)| format!("{key}={}", to_text(value)))
                .collect();
            eprintln!("{MUTED}matrix: {}{MUTED:#}", values.join(", "));
        }
        contexts.insert("matrix".to_owned(), values.into());

        let setting = |name: &str| {
            [job, &self.data]
                .into_iter()
                .filter_map(|level| level["defaults"]["run"].get(name))
                .map(to_text)
                .next()
        };
        let steps = job["steps"]
            .as_array()
            .with_context(|| format!("job {id} has no steps"))?
            .iter()
            .enumerate()
            .map(|(index, step)| {
                JobStep::parse(step).with_context(|| format!("job {id}, step {}", index + 1))
            })
            .collect::<Result<_>>()?;

        Ok(Job {
            is_for_windows: runs_on.contains("windows"),
            env: vec![object(self.data.get("env")), object(job.get("env"))],
            shell: setting("shell"),
            directory: setting("working-directory"),
            warning: self.find_risk(job),
            contexts,
            steps,
            id,
        })
    }

    pub fn steps(&self, job: &Job) -> Result<Vec<Step>> {
        let spots = yaml::find_steps(&self.original.replace("\r\n", "\n"), &job.id)?;
        let scope = Scope {
            contexts: job.contexts.clone(),
            has_failed: false,
        };
        Ok(job
            .steps
            .iter()
            .zip(spots)
            .enumerate()
            .map(|(index, (step, spot))| {
                let title = step.title();
                let line = spot.run.as_ref().map_or(spot.line, |run| run.key.line);
                Step {
                    index: index + 1,
                    line,
                    first_line: line,
                    last_line: line,
                    title: scope.expand(&title).unwrap_or(title),
                    source: match &step.task {
                        Task::Run { script, .. } => script.trim_end().to_owned(),
                        Task::Uses { action, .. } => action.clone(),
                    },
                    is_editable: spot.run.is_some(),
                }
            })
            .collect())
    }

    pub fn write_commands(&self, job: &str, steps: &[Step]) -> Result<()> {
        let current = fs::read_to_string(&self.path)
            .with_context(|| format!("cannot read {}", self.path.display()))?;
        if current != self.original {
            bail!("{} changed during the run, so it was not saved", self.name);
        }

        let source = current.replace("\r\n", "\n");
        let mut lines: Vec<String> = source.split('\n').map(str::to_owned).collect();
        let spots = yaml::find_steps(&source, job)?;
        let mut expected = self.data.clone();
        for step in steps.iter().rev() {
            let spot = spots
                .get(step.index - 1)
                .and_then(|spots| spots.run.as_ref())
                .context("only run steps can be saved")?;
            let command = step.command();
            replace_command(&mut lines, spot, &command);
            expected["jobs"][job]["steps"][step.index - 1]["run"] = json!(command);
        }

        let edited = lines.join("\n");
        let is_same = yaml::parse(&edited)
            .is_ok_and(|saved| trim_commands(saved, job) == trim_commands(expected, job));
        if !is_same {
            bail!(
                "cannot save this edit without changing the rest of {}",
                self.name
            );
        }
        let edited = if current.contains("\r\n") {
            edited.replace('\n', "\r\n")
        } else {
            edited
        };
        fs::write(&self.path, edited)
            .with_context(|| format!("cannot write {}", self.path.display()))
    }

    fn choose_job(&self, requested: Option<&str>) -> Result<(String, &Value)> {
        let jobs = self.data["jobs"].as_object().context("no jobs")?;
        let names = || {
            jobs.keys()
                .map(|name| format!("  {name}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        if let Some(requested) = requested {
            return jobs
                .get(requested)
                .map(|job| (requested.to_owned(), job))
                .with_context(|| {
                    format!("there is no job {requested}, choose one of\n{}", names())
                });
        }
        match jobs.iter().next() {
            Some((name, job)) if jobs.len() == 1 => Ok((name.clone(), job)),
            _ => bail!("choose a job with --job\n{}", names()),
        }
    }

    fn contexts(&self, shell: &Shell, job: &str, workspace: &Path) -> Map<String, Value> {
        let git = |args: &[&str]| {
            shell
                .tool("git")
                .args(args)
                .current_dir(workspace)
                .stderr(std::process::Stdio::null())
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
                .unwrap_or_default()
        };
        let variable = |name: &str| env::var(name).unwrap_or_default();

        let git_ref = git(&["symbolic-ref", "-q", "HEAD"]);
        let repository = repository_name(&git(&["remote", "get-url", "origin"]));
        let owner = repository.split('/').next().unwrap_or_default().to_owned();
        let server =
            env::var("GITHUB_SERVER_URL").unwrap_or_else(|_| "https://github.com".to_owned());
        let triggers: Vec<String> = match &self.data["on"] {
            Value::Object(events) => events.keys().cloned().collect(),
            Value::Array(events) => events.iter().map(to_text).collect(),
            event => vec![to_text(event)],
        };
        let event = if triggers.iter().any(|name| name == "push") {
            "push".to_owned()
        } else {
            triggers.first().cloned().unwrap_or_default()
        };
        let inputs: Map<String, Value> = object(self.data["on"]["workflow_dispatch"].get("inputs"))
            .into_iter()
            .map(|(name, input)| (name, input.get("default").cloned().unwrap_or_default()))
            .collect();

        let mut contexts = object(Some(&json!({
            "github": {
                "action": "",
                "action_path": "",
                "actor": owner,
                "api_url": "https://api.github.com",
                "base_ref": "",
                "event": {"inputs": inputs},
                "event_name": event,
                "graphql_url": "https://api.github.com/graphql",
                "head_ref": "",
                "job": job,
                "ref": git_ref,
                "ref_name": git_ref.trim_start_matches("refs/heads/"),
                "ref_type": "branch",
                "repository": repository,
                "repository_owner": owner,
                "run_attempt": "1",
                "run_id": "1",
                "run_number": "1",
                "server_url": server,
                "sha": git(&["rev-parse", "HEAD"]),
                "token": variable("GITHUB_TOKEN"),
                "triggering_actor": owner,
                "workflow": self.data.get("name").map_or_else(|| self.name.clone(), to_text),
                "workspace": workspace.to_string_lossy(),
            },
            "job": {"status": "success"},
            "inputs": inputs,
            "env": {},
        })));

        for kind in ["secrets", "vars"] {
            let values: Map<String, Value> = find_names(&self.data.to_string(), kind)
                .into_iter()
                .map(|name| {
                    let value = env::var(&name).ok();
                    if value.is_none() && name != "GITHUB_TOKEN" {
                        eprintln!(
                            "{NOTICE}{kind}.{name} is empty, set the {name} environment variable to use it{NOTICE:#}"
                        );
                    }
                    (name, value.unwrap_or_default().into())
                })
                .collect();
            contexts.insert(kind.to_owned(), values.into());
        }
        contexts
    }

    fn find_risk(&self, job: &Value) -> Option<String> {
        if let Some(environment) = job.get("environment") {
            let name = environment.get("name").unwrap_or(environment);
            return Some(format!("this job deploys to {}", to_text(name)));
        }
        let permissions = job
            .get("permissions")
            .or_else(|| self.data.get("permissions"))?;
        let writes = match permissions {
            Value::Object(entries) => entries
                .iter()
                .find(|(_, level)| *level == "write")
                .map(|(name, _)| format!("{name}: write")),
            Value::String(level) if level == "write-all" => Some(level.clone()),
            _ => None,
        }?;
        Some(format!(
            "this job can change things outside your PC ({writes})"
        ))
    }
}

pub fn find_names(text: &str, context: &str) -> Vec<String> {
    let mut names: Vec<String> = text
        .match_indices(&format!("{context}."))
        .filter(|(index, _)| {
            !text[..*index].ends_with(|last: char| last.is_alphanumeric() || "._-/".contains(last))
        })
        .map(|(index, found)| {
            text[index + found.len()..]
                .chars()
                .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
                .collect()
        })
        .filter(|name: &String| !name.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

pub fn object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn repository_name(url: &str) -> String {
    let path = url.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.rsplit(['/', ':']);
    match (parts.next(), parts.next()) {
        (Some(name), Some(owner)) if !owner.is_empty() => format!("{owner}/{name}"),
        _ => String::new(),
    }
}

fn choose_matrix(
    job: &Value,
    contexts: &Map<String, Value>,
    requested: &[(String, String)],
) -> Result<(Map<String, Value>, String)> {
    let scope = Scope {
        contexts: contexts.clone(),
        has_failed: false,
    };
    let matrix = scope.expand_value(&job["strategy"]["matrix"])?;
    let matching: Vec<Map<String, Value>> = expand_matrix(&object(Some(&matrix)))
        .into_iter()
        .filter(|values| {
            requested.iter().all(|(key, wanted)| {
                find_key(values, key).is_some_and(|value| to_text(value) == *wanted)
            })
        })
        .collect();
    if matching.is_empty() {
        bail!("the matrix has no combination like that");
    }

    let mut choices = Vec::new();
    for values in matching {
        let mut contexts = contexts.clone();
        contexts.insert("matrix".to_owned(), values.clone().into());
        let scope = Scope {
            contexts,
            has_failed: false,
        };
        let runs_on = scope.expand_value(&job["runs-on"])?;
        choices.push((values, runs_on.to_string().to_lowercase()));
    }
    let own = ["windows", "macos", "ubuntu", "linux"]
        .into_iter()
        .filter(|name| match *name {
            "windows" => cfg!(windows),
            "macos" => cfg!(target_os = "macos"),
            _ => cfg!(target_os = "linux"),
        })
        .collect::<Vec<_>>();
    let is_native = |runs_on: &str| own.iter().any(|name| runs_on.contains(name));
    let position = choices
        .iter()
        .position(|(_, runs_on)| is_native(runs_on))
        .unwrap_or(0);
    let (values, runs_on) = choices.swap_remove(position);

    let is_for_other_system = !is_native(&runs_on)
        && ["windows", "macos", "ubuntu", "linux"]
            .iter()
            .any(|name| runs_on.contains(name));
    if is_for_other_system {
        eprintln!(
            "{NOTICE}this job is meant for {}, so some steps may not work here{NOTICE:#}",
            runs_on.trim_matches('"')
        );
    }
    Ok((values, runs_on))
}

fn expand_matrix(matrix: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let mut combinations = vec![Map::new()];
    for (key, values) in matrix {
        let Value::Array(values) = values else {
            continue;
        };
        if key == "include" || key == "exclude" {
            continue;
        }
        combinations = combinations
            .iter()
            .flat_map(|combination| {
                values.iter().map(|value| {
                    let mut combination = combination.clone();
                    combination.insert(key.clone(), value.clone());
                    combination
                })
            })
            .collect();
    }

    let list = |name: &str| -> Vec<Map<String, Value>> {
        matrix
            .get(name)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|entry| object(Some(entry)))
            .collect()
    };
    let excluded = list("exclude");
    combinations.retain(|combination| {
        !excluded.iter().any(|entry| {
            entry
                .iter()
                .all(|(key, value)| combination.get(key) == Some(value))
        })
    });

    let has_values = combinations
        .iter()
        .any(|combination| !combination.is_empty());
    let original = if has_values {
        combinations.clone()
    } else {
        combinations.clear();
        Vec::new()
    };
    for entry in list("include") {
        let mut was_added = false;
        for (combination, original) in combinations.iter_mut().zip(&original) {
            let fits = entry
                .iter()
                .all(|(key, value)| original.get(key).is_none_or(|old| old == value));
            if fits {
                combination.extend(entry.clone());
                was_added = true;
            }
        }
        if !was_added {
            combinations.push(entry);
        }
    }
    if combinations.is_empty() && !has_values && excluded.is_empty() {
        combinations.push(Map::new());
    }
    combinations
}

fn trim_commands(mut data: Value, job: &str) -> Value {
    if let Some(steps) = data["jobs"][job]["steps"].as_array_mut() {
        for step in steps {
            if let Some(run) = step.get_mut("run") {
                *run = to_text(run).trim_end().into();
            }
        }
    }
    data
}

fn replace_command(lines: &mut Vec<String>, spot: &Spot, command: &str) {
    let key_line = spot.key.line - 1;
    let value_column = byte_index(&lines[key_line], spot.key.column + "run:".len());
    let old_value = lines[key_line][value_column..].trim_start().to_owned();
    let is_block = old_value.starts_with(['|', '>']);

    if !is_block && spot.start.line == spot.end.line && !command.contains('\n') {
        let line = &lines[spot.start.line - 1];
        let start = byte_index(line, spot.start.column);
        let end = byte_index(line, spot.end.column);
        let edited = format!("{}{}{}", &line[..start], quote(command), &line[end..]);
        lines[spot.start.line - 1] = edited;
        return;
    }

    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut end = key_line + 1;
    while end < lines.len()
        && (lines[end].trim().is_empty() || indent(&lines[end]) > spot.key.column)
    {
        end += 1;
    }
    while end > key_line + 1 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }

    let body_indent = lines[key_line + 1..end]
        .iter()
        .find(|line| is_block && !line.trim().is_empty())
        .map_or(spot.key.column + 2, |line| indent(line));
    let header = if old_value.starts_with('|') {
        old_value
    } else {
        "|".to_owned()
    };
    let mut block = vec![format!("{} {header}", &lines[key_line][..value_column])];
    block.extend(command.split('\n').map(|line| {
        if line.is_empty() {
            String::new()
        } else {
            format!("{}{line}", " ".repeat(body_indent))
        }
    }));
    lines.splice(key_line..end, block);
}

fn byte_index(line: &str, column: usize) -> usize {
    line.char_indices()
        .nth(column)
        .map_or(line.len(), |(index, _)| index)
}

fn quote(command: &str) -> String {
    let is_plain = command.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '.')
        && !command.contains(": ")
        && !command.contains(" #")
        && !command.ends_with(':')
        && yaml::parse(&format!("[{command}]")).is_ok_and(|value| value == json!([command]));
    if is_plain {
        command.to_owned()
    } else {
        format!("'{}'", command.replace('\'', "''"))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{expand_matrix, find_names, repository_name};

    #[test]
    fn expands_a_matrix_like_github() {
        let matrix = json!({
            "fruit": ["apple", "pear"],
            "animal": ["cat", "dog"],
            "exclude": [{"fruit": "pear", "animal": "dog"}],
            "include": [
                {"color": "green"},
                {"color": "pink", "animal": "cat"},
                {"fruit": "banana"},
            ],
        });
        let combinations: Vec<_> = expand_matrix(matrix.as_object().unwrap())
            .into_iter()
            .map(serde_json::Value::from)
            .collect();
        assert_eq!(
            combinations,
            [
                json!({"fruit": "apple", "animal": "cat", "color": "pink"}),
                json!({"fruit": "apple", "animal": "dog", "color": "green"}),
                json!({"fruit": "pear", "animal": "cat", "color": "pink"}),
                json!({"fruit": "banana"}),
            ]
        );
    }

    #[test]
    fn finds_secret_names() {
        let text = "${{ secrets.TOKEN }} ${{secrets.A||secrets.TOKEN}} my-secrets.txt";
        assert_eq!(find_names(text, "secrets"), ["A", "TOKEN"]);
    }

    #[test]
    fn reads_repository_names() {
        for url in [
            "https://github.com/me/app.git",
            "git@github.com:me/app.git",
            "ssh://git@github.com/me/app/",
        ] {
            assert_eq!(repository_name(url), "me/app");
        }
        assert_eq!(repository_name(""), "");
    }
}
