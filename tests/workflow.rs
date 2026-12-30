use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;

const WORKFLOW: &str = ".github/workflows/ci.yml";

struct Project {
    dir: TempDir,
}

struct Finished {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Project {
    fn new(workflow: &str) -> Self {
        let project = Self {
            dir: TempDir::new().unwrap(),
        };
        project.write(WORKFLOW, workflow);
        project
    }

    fn with_steps(steps: &str) -> Self {
        Self::new(&format!(
            "on: push\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n{steps}"
        ))
    }

    fn write(&self, path: &str, content: &str) {
        write(&self.dir.path().join(path), content);
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.dir.path().join(path)).unwrap()
    }

    fn add_action(&self, name: &str, files: &[(&str, &str)]) {
        let dir = self.dir.path().join("server").join(name);
        for (path, content) in files {
            write(&dir.join(path), content);
        }
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "test",
            ],
            &["tag", "v1"],
        ] {
            let status = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    fn run(&self, input: &str) -> Finished {
        self.run_with(&[], input, &[])
    }

    fn run_with(&self, options: &[&str], input: &str, env: &[(&str, &str)]) -> Finished {
        let server = self.dir.path().join("server");
        let server = server.to_string_lossy().replace('\\', "/");
        let mut child = Command::new(env!("CARGO_BIN_EXE_steprewind"))
            .arg("run")
            .args(options)
            .arg(WORKFLOW)
            .current_dir(self.dir.path())
            .env(
                "GITHUB_SERVER_URL",
                format!("file:///{}", server.trim_start_matches('/')),
            )
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let output = child.wait_with_output().unwrap();
        Finished {
            code: output.status.code().unwrap(),
            stdout: String::from_utf8(output.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn assert_output(steps: &str, expected: &str) {
    let run = Project::with_steps(steps).run("");
    assert_eq!(run.stdout, expected, "{}", run.stderr);
    assert_eq!(run.code, 0, "{}", run.stderr);
}

#[test]
fn passes_values_between_steps() {
    assert_output(
        r#"
      - id: first
        run: |
          echo "A=one" >> "$GITHUB_ENV"
          printf 'B<<END\ntwo\nlines\nEND\n' >> "$GITHUB_ENV"
          echo "answer=42" >> "$GITHUB_OUTPUT"
          mkdir tools
          printf '#!/bin/sh\necho from-tool\n' > tools/my-tool
          chmod +x tools/my-tool
          echo "$PWD/tools" >> "$GITHUB_PATH"
          local_value=gone
      - run: echo "$A|$B|${{ steps.first.outputs.answer }}|$local_value"
      - run: sh tools/my-tool
"#,
        "one|two\nlines|42|\nfrom-tool\n",
    );
}

#[test]
fn uses_env_defaults_and_folders() {
    let project = Project::new(
        r#"
on: [push]
env: {LEVEL: workflow, KEPT: workflow}
defaults: {run: {working-directory: sub}}
jobs:
  test:
    runs-on: ubuntu-latest
    env: {LEVEL: job}
    steps:
      - run: echo "$LEVEL $KEPT ${PWD##*/}"
      - run: echo "$LEVEL ${{ env.LEVEL }} ${PWD##*/}"
        env: {LEVEL: step}
        working-directory: .github
"#,
    );
    project.write("sub/file", "");
    let run = project.run("");
    assert_eq!(
        run.stdout, "job workflow sub\nstep step .github\n",
        "{}",
        run.stderr
    );
}

#[test]
fn stops_at_the_first_error_like_github() {
    let run = Project::with_steps(
        "      - run: |\n          false\n          echo no\n      - run: echo no\n",
    )
    .run("");
    assert_eq!((run.code, run.stdout.as_str()), (1, ""));
    assert!(run.stderr.contains("step 1/2 failed"), "{}", run.stderr);
    assert!(run.stderr.contains("ci.yml:6:"), "{}", run.stderr);
}

#[test]
fn only_named_bash_uses_pipefail() {
    assert_output("      - run: false | cat\n", "");
    let run = Project::with_steps("      - run: false | cat\n        shell: bash\n").run("");
    assert_eq!(run.code, 1);
}

#[test]
fn follows_conditions() {
    assert_output(
        r#"
      - run: echo "never"
        if: github.event_name == 'release'
      - id: risky
        run: exit 3
        continue-on-error: true
      - run: echo "${{ steps.risky.outcome }} ${{ steps.risky.conclusion }}"
      - run: echo "never"
        if: failure()
      - run: echo "last"
        if: ${{ always() }}
"#,
        "failure success\nlast\n",
    );
}

#[test]
fn rewinds_files_and_job_state() {
    let project = Project::with_steps(
        r#"
      - run: echo "A=1" >> "$GITHUB_ENV"
      - id: second
        run: |
          echo x >> log
          echo "A=2" >> "$GITHUB_ENV"
          echo "made=yes" >> "$GITHUB_OUTPUT"
      - run: |
          echo "$A ${{ steps.second.outputs.made }} $(wc -l < log | tr -d ' ')"
          exit 1
"#,
    );
    let run = project.run(":d 2\n:rw 2\n:c\n:q\n");
    assert_eq!(run.stdout, "2 yes 1\n2 yes 1\n", "{}", run.stderr);
    for line in [
        "+ log",
        "~ $A: \"1\" -> \"2\"",
        "+ steps.second.outputs.made: \"yes\"",
    ] {
        assert!(run.stderr.contains(line), "{}", run.stderr);
    }
}

#[test]
fn saves_edits_without_touching_the_rest() {
    let source = "# top\non: push\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      # first\n      - name: greet\n        run: flase # typo\n\n      - run: echo done\n";
    let project = Project::new(source);
    let run = project.run(":e\necho 'a: b'\ny\n");
    assert_eq!(run.stdout, "a: b\ndone\n", "{}", run.stderr);
    assert_eq!(
        project.read(WORKFLOW),
        source.replace("run: flase # typo", "run: 'echo ''a: b''' # typo")
    );
}

#[test]
fn saves_edits_to_blocks() {
    let source = "on: push\r\njobs:\r\n  test:\r\n    runs-on: ubuntu-latest\r\n    steps:\r\n      - run: |\r\n            echo one\r\n\r\n            flase\r\n\r\n      # next\r\n      - run: echo done\r\n";
    let project = Project::new(source);
    let run = project.run_with(&[], ":e\ny\n", &[("EDITOR", "sed -i s/flase/true/")]);
    assert_eq!(run.stdout, "one\none\ndone\n", "{}", run.stderr);
    assert_eq!(project.read(WORKFLOW), source.replace("flase", "true"));
}

#[test]
fn asks_which_job_to_run() {
    let project = Project::new(
        "on: push\njobs:\n  one:\n    runs-on: x\n    steps: [{run: echo 1}]\n  two:\n    runs-on: x\n    steps: [{run: echo 2}]\n",
    );
    let run = project.run("");
    assert_eq!(run.code, 2);
    assert!(run.stderr.contains("--job\n  one\n  two"), "{}", run.stderr);
    assert_eq!(project.run_with(&["--job", "two"], "", &[]).stdout, "2\n");
    assert_eq!(project.run_with(&["--job", "three"], "", &[]).code, 2);
}

#[test]
fn chooses_a_matrix_combination() {
    let project = Project::new(
        "on: push\njobs:\n  test:\n    strategy:\n      matrix:\n        os: [windows-latest, ubuntu-latest, macos-latest]\n        node: [20, 24]\n    runs-on: ${{ matrix.os }}\n    defaults: {run: {shell: bash}}\n    steps:\n      - run: echo ${{ matrix.os }} ${{ matrix.node }}\n",
    );
    let own = match std::env::consts::OS {
        "windows" => "windows-latest",
        "macos" => "macos-latest",
        _ => "ubuntu-latest",
    };
    assert_eq!(project.run("").stdout, format!("{own} 20\n"));
    let run = project.run_with(&["--matrix", "node=24"], "", &[]);
    assert_eq!(run.stdout, format!("{own} 24\n"));
    assert_eq!(project.run_with(&["--matrix", "node=1"], "", &[]).code, 2);
}

#[test]
fn pauses_before_steps_with_secrets() {
    let project = Project::with_steps(
        "      - run: echo safe\n      - run: echo \"[$TOKEN]\"\n        env:\n          TOKEN: ${{ secrets.MY_TOKEN }}\n",
    );
    let run = project.run_with(&[], "", &[("MY_TOKEN", "abc")]);
    assert_eq!(run.stdout, "safe\n", "{}", run.stderr);
    assert!(run.stderr.contains("uses the secret MY_TOKEN"));
    let run = project.run_with(&[], "y\n", &[("MY_TOKEN", "abc")]);
    assert_eq!(run.stdout, "safe\n[abc]\n");
}

#[test]
fn pauses_before_jobs_that_can_write() {
    let project = Project::new(
        "on: push\npermissions: {contents: write}\njobs:\n  release:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo released\n",
    );
    let run = project.run("");
    assert_eq!(run.stdout, "");
    assert!(run.stderr.contains("contents: write"), "{}", run.stderr);
}

#[test]
fn refuses_jobs_it_cannot_run() {
    let project = Project::new(
        "on: push\njobs:\n  test:\n    runs-on: ubuntu-latest\n    services: {db: {image: postgres}}\n    steps: [{run: echo no}]\n",
    );
    let run = project.run("");
    assert_eq!((run.code, run.stdout.as_str()), (2, ""));
    assert!(run.stderr.contains("services"), "{}", run.stderr);
}

#[test]
fn reports_values_it_does_not_know() {
    let run = Project::with_steps("      - run: echo ${{ needs.build.outputs.x }}\n").run("");
    assert_eq!((run.code, run.stdout.as_str()), (1, ""));
    assert!(run.stderr.contains("needs is not known"), "{}", run.stderr);
}

#[test]
fn skips_actions_that_need_github() {
    let run = Project::with_steps(
        "      - uses: actions/checkout@v7\n      - uses: actions/cache@v5\n        with: {path: x, key: \"${{ hashFiles('x') }}\"}\n      - run: ls -A\n",
    )
    .run("");
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (0, ".github\n.steprewind\n"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("your files are already here"));
    assert!(run.stderr.contains("actions/cache@v5 only works on GitHub"));
}

#[test]
fn runs_composite_actions() {
    let project = Project::with_steps(
        r#"
      - id: greet
        uses: me/tools/greet@v1
        with: {Who: Ada}
      - run: echo "${{ steps.greet.outputs.text }} $SHARED"
"#,
    );
    let action = r#"
name: greet
inputs:
  who: {default: nobody}
  mark: {default: "${{ github.job }}"}
outputs:
  text: {value: "${{ steps.make.outputs.text }}"}
runs:
  using: composite
  steps:
    - id: make
      shell: bash
      run: |
        echo "text=$(cat "$GITHUB_ACTION_PATH/word") $WHO ${{ inputs.mark }}" >> "$GITHUB_OUTPUT"
        echo "SHARED=yes" >> "$GITHUB_ENV"
      env: {WHO: "${{ inputs.who }}"}
    - uses: ./local
"#;
    project.add_action(
        "me/tools",
        &[("greet/action.yml", action), ("greet/word", "hello")],
    );
    project.write(
        "local/action.yml",
        "runs:\n  using: composite\n  steps:\n    - run: echo local\n      shell: sh\n",
    );
    let run = project.run("\n");
    assert_eq!(run.stdout, "local\nhello Ada test yes\n", "{}", run.stderr);
}

#[test]
fn stops_a_composite_action_at_its_first_error() {
    let project = Project::with_steps("      - uses: ./local\n");
    project.write(
        "local/action.yml",
        "runs:\n  using: composite\n  steps:\n    - run: exit 4\n      shell: bash\n    - run: echo no\n      shell: bash\n    - run: echo cleanup\n      if: always()\n      shell: bash\n",
    );
    let run = project.run("");
    assert_eq!(
        (run.code, run.stdout.as_str()),
        (4, "cleanup\n"),
        "{}",
        run.stderr
    );
}

#[test]
fn runs_javascript_actions_and_their_cleanup() {
    let project = Project::with_steps(
        r#"
      - id: js
        uses: me/js@v1
        with: {some-value: hi}
      - run: echo "${{ steps.js.outputs.new }} ${{ steps.js.outputs.old }}"
"#,
    );
    let main = r#"
const fs = require("fs");
console.log("main", process.env["INPUT_SOME-VALUE"], process.env.INPUT_OTHER);
fs.appendFileSync(process.env.GITHUB_OUTPUT, "new=file\n");
fs.appendFileSync(process.env.GITHUB_STATE, "seen=yes\n");
console.log("::set-output name=old::a%0Ab");
console.log("::debug::hidden");
"#;
    project.add_action(
        "me/js",
        &[
            (
                "action.yml",
                "inputs:\n  other: {default: 5}\nruns:\n  using: node24\n  main: main.js\n  post: post.js\n",
            ),
            ("main.js", main),
            ("post.js", "console.log('post', process.env.STATE_seen);\n"),
        ],
    );
    let run = project.run("\n");
    assert_eq!(
        run.stdout, "main hi 5\nfile a\nb\npost yes\n",
        "{}",
        run.stderr
    );
    assert_eq!(run.code, 0);
}

#[test]
fn explains_actions_it_cannot_run() {
    let project = Project::with_steps(
        "      - uses: docker://alpine\n      - uses: me/missing@v1\n      - run: echo done\n",
    );
    let run = project.run(":c\n\n:c\n");
    assert!(run.stderr.contains("runs in Docker"), "{}", run.stderr);
    assert!(run.stderr.contains("cannot download"), "{}", run.stderr);
    assert_eq!(run.stdout, "done\n");
}

#[test]
#[cfg(windows)]
fn runs_windows_shells() {
    let project = Project::new(
        "on: push\njobs:\n  test:\n    runs-on: windows-latest\n    steps:\n      - run: |\n          \"B=kept\" >> $env:GITHUB_ENV\n          Write-Output \"ps $env:RUNNER_OS\"\n      - run: echo cmd %B%\n        shell: cmd\n      - run: Get-Item missing\n",
    );
    let run = project.run("");
    assert!(
        run.stdout.starts_with("ps Windows\ncmd kept\n"),
        "{}",
        run.stdout
    );
    assert!(run.stderr.contains("step 3/3 failed"), "{}", run.stderr);
}

#[test]
fn lists_the_steps_of_a_job() {
    let project =
        Project::with_steps("      - name: build it\n        run: make\n      - uses: a/b@v1\n");
    let output = Command::new(env!("CARGO_BIN_EXE_steprewind"))
        .args(["steps", WORKFLOW])
        .current_dir(project.dir.path())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "  1  line 7    build it\n  2  line 8    a/b@v1\n"
    );
}

#[test]
#[cfg(windows)]
fn leaves_the_installed_python_alone() {
    let run = Project::with_steps("      - uses: actions/setup-python@v6\n").run("");
    assert_eq!(run.code, 0);
    assert!(
        run.stderr.contains("yours is used instead"),
        "{}",
        run.stderr
    );
}

#[test]
fn asks_before_running_downloaded_actions() {
    let project = Project::with_steps(
        "      - run: echo first\n      - uses: me/one@v1\n      - uses: me/two@v1\n",
    );
    let run = project.run("");
    assert_eq!(run.stdout, "first\n");
    assert!(
        run.stderr.contains("\n  me/one@v1\n  me/two@v1"),
        "{}",
        run.stderr
    );
    assert!(!run.stderr.contains("downloaded"), "{}", run.stderr);
}

#[test]
fn opens_the_prompt_when_the_answer_is_no() {
    let project = Project::with_steps("      - uses: me/one@v1\n      - run: echo second\n");
    let run = project.run("n\n:s\n:q\n");
    assert_eq!((run.code, run.stdout.as_str()), (1, ""));
    assert!(run.stderr.contains("continue? [Y/n]"), "{}", run.stderr);
    assert!(
        run.stderr.contains("stopped before step 1/2"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("echo second"), "{}", run.stderr);
}

#[test]
fn needs_a_typed_yes_for_secrets() {
    let project = Project::with_steps("      - run: echo ${{ secrets.MY_TOKEN }}\n");
    let run = project.run_with(&[], "\n:q\n", &[("MY_TOKEN", "abc")]);
    assert_eq!((run.code, run.stdout.as_str()), (1, ""));
    assert!(run.stderr.contains("continue? [y/N]"), "{}", run.stderr);
}
