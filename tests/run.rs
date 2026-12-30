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

fn run_with(source: &str, args: &[&str]) -> (i32, String, String) {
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
    run_with(source, &[])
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
fn keeps_unset_variables() {
    assert_stdout("unset HOME\ntrue\necho \"${HOME-gone}\"\n", "gone\n");
}

#[test]
fn keeps_unix_paths() {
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
fn keeps_shell_state() {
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
fn passes_arguments() {
    let (code, stdout, stderr) = run_with(
        "echo \"$#\"\nshift\necho \"$1|$2\"\n",
        &["first", "*", "it's here"],
    );
    assert_eq!((code, stdout.as_str()), (0, "3\n*|it's here\n"), "{stderr}");
}

#[test]
fn stops_on_failure() {
    let (code, stdout, stderr) = run("echo one\nls missing-file\necho two\n");
    assert_ne!(code, 0);
    assert_eq!(stdout, "one\n");
    assert!(stderr.contains("step 2/3 failed"), "{stderr}");
    assert!(stderr.contains("script.sh:2:"), "{stderr}");
}

#[test]
fn errexit_stops_blocks() {
    let (code, stdout, _) =
        run("set -e\nif true; then\n  bash -c 'exit 4'\n  echo no\nfi\necho no\n");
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
fn runs_exit_trap_once() {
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
fn accepts_crlf() {
    assert_stdout(
        "value=1\r\nif true; then\r\n  echo \"$value\"\r\nfi\r\n",
        "1\n",
    );
}

#[test]
fn reports_line_numbers() {
    let (_, stdout, stderr) = run("true\n\necho $LINENO\nmissing-command\n");
    assert_eq!(stdout, "3\n");
    assert!(stderr.contains("script.sh: line 4:"), "{stderr}");
}

#[test]
fn rejects_syntax_errors() {
    let (code, stdout, stderr) = run("echo one\nif true; then\n");
    assert_eq!((code, stdout.as_str()), (2, ""));
    assert!(stderr.contains("syntax error"), "{stderr}");
}

#[test]
fn keeps_exit_status() {
    let (_, stdout, stderr) = run(
        "(exit 0) | (exit 3) | (exit 0)\necho \"$? ${PIPESTATUS[*]}\"\n! true\necho \"$?\"\nmkdir sub\ncd $_\necho \"${PWD##*/}\"\n",
    );
    assert_eq!(stdout, "0 0 3 0\n1\nsub\n", "{stderr}");
}

#[test]
fn keeps_types() {
    assert_stdout("declare -i total\ntotal=2+3\necho \"$total\"\n", "5\n");
}

#[test]
fn keeps_matches() {
    let supported = run("([[ a =~ a ]] && BASH_REMATCH=(1)) 2>/dev/null || exit 9\n").0 == 0;
    if supported {
        assert_stdout(
            "[[ ab-12 =~ ([a-z]+)-([0-9]+) ]]\necho \"${BASH_REMATCH[2]}\"\n",
            "12\n",
        );
    }
}

#[test]
fn waits_in_strict_mode() {
    assert_stdout(
        "set -euo pipefail\nsleep 0.1 &\npid=$!\nwait \"$pid\"\necho done\n",
        "done\n",
    );
}

#[test]
fn keeps_aliases() {
    assert_stdout(
        "shopt -s expand_aliases\nalias hi='echo hello'\nhi\n",
        "hello\n",
    );
}

#[test]
fn allows_replaced_builtins() {
    assert_stdout(
        "echo() { builtin echo \"[$*]\"; }\nread() { :; }\ndeclare() { :; }\ncd() { builtin cd \"$@\" && echo moved; }\nmkdir sub\ncd sub\necho hi\n",
        "[moved]\n[hi]\n",
    );
}

#[test]
fn waits_for_jobs() {
    assert_stdout(
        "(sleep 0.3; echo late > file) &\nwait\ncat file\n(sleep 0.3; exit 3) &\npid=$!\nwait \"$pid\" || echo \"code $?\"\n",
        "late\ncode 3\n",
    );
}

#[test]
fn stops_jobs() {
    assert_stdout(
        "sleep 60 &\nkill $!\nsleep 60 &\ntrap 'kill $(jobs -p) && echo stopped' EXIT\ntrue\n",
        "stopped\n",
    );
}

#[test]
fn keeps_redirections() {
    assert_stdout(
        "exec 3>&1 > log\necho one\necho two\nexec >&3\ncat log\n",
        "one\ntwo\n",
    );
}

#[test]
fn warns_about_lost_redirections() {
    let (_, _, stderr) = run("echo a > file\nexec 4< file\n");
    assert!(stderr.contains("can't keep this open"), "{stderr}");
}

#[test]
fn keeps_quoted_text() {
    assert_stdout(
        "cat <<'END'\n$! ${BASH_SOURCE[0]}\nEND\necho '$! $$'\n(return 0 2>/dev/null) || echo direct\n",
        "$! ${BASH_SOURCE[0]}\n$! $$\ndirect\n",
    );
}

#[test]
fn splits_heredocs_in_substitutions() {
    assert_stdout("x=$(cat <<END\na b\nEND\n)\necho \"$x\"\n", "a b\n");
}

#[test]
fn keeps_process_id() {
    assert_stdout("echo x > \"file.$$\"\ncat \"file.$$\"\n", "x\n");
}
