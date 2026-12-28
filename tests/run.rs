use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

fn steprewind(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_steprewind"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn run_with_args(source: &str, args: &[&str]) -> (i32, String, String) {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("script.sh"), source).unwrap();
    let mut command = vec!["run", "script.sh"];
    command.extend(args);
    let output = steprewind(dir.path(), &command);
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn run(source: &str) -> (i32, String, String) {
    run_with_args(source, &[])
}

fn assert_stdout(source: &str, expected: &str) {
    let (code, stdout, stderr) = run(source);
    assert_eq!(stdout, expected, "{stderr}");
    assert_eq!(code, 0, "{stderr}");
}

#[test]
fn keeps_variables() {
    assert_stdout(
        "plain=1.2\nexport shared='a b'\nlist=(one 'two three')\nreadonly fixed=5\nmultiline=$'x\\ny'\necho \"$plain|$shared|${list[1]}|$fixed|$multiline\"\nbash -c 'echo \"$shared|$plain\"'\n",
        "1.2|a b|two three|5|x\ny\na b|\n",
    );
}

#[test]
fn keeps_associative_arrays() {
    let supported = run("(declare -A map) 2>/dev/null || exit 9\n").0 == 0;
    if supported {
        assert_stdout(
            "declare -A map=([key]='a b')\ntrue\necho \"${map[key]}\"\n",
            "a b\n",
        );
    }
}

#[test]
fn keeps_unset_variables_unset() {
    assert_stdout("unset HOME\ntrue\necho \"${HOME-gone}\"\n", "gone\n");
}

#[test]
fn does_not_rewrite_unix_paths() {
    assert_stdout(
        "export prefix=/foo\ntrue\ntrue\necho \"$prefix\"\n",
        "/foo\n",
    );
}

#[test]
fn keeps_path_stable() {
    assert_stdout(
        "before=$PATH\ntrue\ntrue\n[ \"$before\" = \"$PATH\" ] && echo same\n",
        "same\n",
    );
}

#[test]
fn keeps_functions_options_and_directory() {
    assert_stdout(
        "greet() {\n  echo \"hi $1\"\n}\nshopt -s nullglob\nmkdir sub\ncd sub\ngreet bob\necho *.none\necho \"${PWD##*/}\"\ncd - >/dev/null\nls -d sub\n",
        "hi bob\n\nsub\nsub\n",
    );
}

#[test]
fn keeps_blocks_together() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("script.sh"),
        "#!/bin/bash\n\nif true; then\n  echo a\n\n  echo b\nfi\ncat <<EOF\n}\nfi\nEOF\necho one \\\n  two\nprintf '%s\n' \"x\ny\"\ncase a in\n  a) echo c ;;\nesac\nf()\n{\n  :\n}\n# end\n",
    )
    .unwrap();
    let output = steprewind(dir.path(), &["steps", "script.sh"]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout
        .lines()
        .map(|line| line.split_whitespace().nth(2).unwrap())
        .collect();
    assert_eq!(lines, ["3", "8", "12", "14", "17", "20"]);
}

#[test]
fn passes_arguments_and_keeps_shift() {
    let (code, stdout, stderr) = run_with_args(
        "echo \"$#\"\nshift\necho \"$1|$2\"\n",
        &["first", "*", "it's here"],
    );
    assert_eq!((code, stdout.as_str()), (0, "3\n*|it's here\n"), "{stderr}");
}

#[test]
fn stops_at_the_failing_step() {
    let (code, stdout, stderr) = run("echo one\nls missing-file\necho two\n");
    assert_ne!(code, 0);
    assert_eq!(stdout, "one\n");
    assert!(stderr.contains("step 2/3 failed"), "{stderr}");
    assert!(stderr.contains("script.sh:2:"), "{stderr}");
}

#[test]
fn stops_inside_a_block_with_errexit() {
    let (code, stdout, _) = run("set -e\nif true; then\n  (exit 4)\n  echo no\nfi\necho no\n");
    assert_eq!((code, stdout.as_str()), (4, ""));
}

#[test]
fn ignores_false_conditions() {
    assert_stdout(
        "set -e\n[ -f missing ] && echo found\necho next\n",
        "next\n",
    );
    assert_stdout("[ -f missing ] && echo found\necho next\n", "next\n");
}

#[test]
fn honours_exit() {
    let (code, stdout, stderr) = run("echo one\nexit 0\necho two\n");
    assert_eq!((code, stdout.as_str()), (0, "one\n"), "{stderr}");
    assert_eq!(run("exit 7\n").0, 7);
}

#[test]
fn runs_exit_trap_once_at_the_end() {
    assert_stdout(
        "name=tmp\ntrap 'echo \"clean $name\"' EXIT\necho one\necho two\n",
        "one\ntwo\nclean tmp\n",
    );
    let (code, stdout, _) = run("trap 'echo \"clean $?\"' EXIT\necho one\nfalse\necho two\n");
    assert_eq!((code, stdout.as_str()), (1, "one\nclean 1\n"));
}

#[test]
fn keeps_error_trap() {
    let (code, stdout, _) = run("trap 'echo broken' ERR\necho one\nfalse\n");
    assert_eq!((code, stdout.as_str()), (1, "one\nbroken\n"));
}

#[test]
fn accepts_windows_line_endings() {
    assert_stdout(
        "value=1\r\nif true; then\r\n  echo \"$value\"\r\nfi\r\n",
        "1\n",
    );
}

#[test]
fn reports_script_line_numbers() {
    let (_, stdout, stderr) = run("true\n\necho $LINENO\nmissing-command\n");
    assert_eq!(stdout, "3\n");
    assert!(stderr.contains("script.sh: line 4:"), "{stderr}");
}

#[test]
fn rejects_syntax_errors_before_running() {
    let (code, stdout, stderr) = run("echo one\nif true; then\n");
    assert_eq!((code, stdout.as_str()), (2, ""));
    assert!(stderr.contains("syntax error"), "{stderr}");
}
