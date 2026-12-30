use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};

use tempfile::TempDir;

struct Run {
    dir: TempDir,
    child: Child,
    stdin: Option<ChildStdin>,
    stderr: BufReader<std::process::ChildStderr>,
}

impl Run {
    fn start(files: &[(&str, &str)], source: &str) -> Self {
        Self::with_editor(files, source, "")
    }

    fn with_editor(files: &[(&str, &str)], source: &str, editor: &str) -> Self {
        Self::with_env(files, source, &[("EDITOR", editor)])
    }

    fn with_breakpoints(source: &str, steps: &str) -> Self {
        Self::with_options(&[], source, &["--break", steps], &[])
    }

    fn with_env(files: &[(&str, &str)], source: &str, variables: &[(&str, &str)]) -> Self {
        Self::with_options(files, source, &[], variables)
    }

    fn with_options(
        files: &[(&str, &str)],
        source: &str,
        options: &[&str],
        variables: &[(&str, &str)],
    ) -> Self {
        let dir = TempDir::new().unwrap();
        for (path, content) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fs::write(dir.path().join("script.sh"), source).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_steprewind"))
            .arg("run")
            .args(options)
            .arg("script.sh")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .envs(variables.iter().copied())
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut run = Self {
            stdin: child.stdin.take(),
            stderr: BufReader::new(child.stderr.take().unwrap()),
            child,
            dir,
        };
        run.wait_for_prompt();
        run
    }

    fn wait_for_prompt(&mut self) -> String {
        let mut output = Vec::new();
        while !output.ends_with(b")> ") {
            let read = self.stderr.read_until(b' ', &mut output).unwrap();
            assert!(read > 0, "no prompt: {}", String::from_utf8_lossy(&output));
        }
        String::from_utf8(output).unwrap()
    }

    fn send(&mut self, command: &str) {
        writeln!(self.stdin.as_mut().unwrap(), "{command}").unwrap();
    }

    fn command(&mut self, command: &str) -> String {
        self.send(command);
        self.wait_for_prompt()
    }

    fn finish(mut self, command: &str) -> (i32, String, TempDir) {
        self.send(command);
        self.close()
    }

    fn close(mut self) -> (i32, String, TempDir) {
        self.stdin.take();
        let mut output = String::new();
        self.stderr.read_to_string(&mut output).unwrap();
        let code = self.child.wait().unwrap().code().unwrap();
        (code, output, self.dir)
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path().join(path)).unwrap()
    }
}

#[test]
fn restores_files() {
    let mut run = Run::start(
        &[
            ("data/a.txt", "one\n"),
            ("data/b.txt", "keep\n"),
            ("old/deep/c.txt", "c\n"),
        ],
        "echo two >> data/a.txt\nrm -r old\nmkdir -p new/deep\necho x > new/deep/x\nfalse\n",
    );
    let modified = fs::metadata(run.path().join("data/b.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(run.read("data/a.txt"), "one\ntwo\n");
    run.command(":rewind 1");
    assert_eq!(run.read("data/a.txt"), "one\n");
    assert_eq!(run.read("old/deep/c.txt"), "c\n");
    assert!(!run.path().join("new").exists());
    assert_eq!(
        fs::metadata(run.path().join("data/b.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        modified
    );
}

#[test]
fn restores_in_place_writes() {
    let mut run = Run::start(
        &[("data.bin", "aaaa")],
        "printf b | dd of=data.bin bs=1 seek=1 conv=notrunc 2>/dev/null\nprintf c | dd of=data.bin bs=1 seek=2 conv=notrunc 2>/dev/null\nfalse\n",
    );
    assert_eq!(run.read("data.bin"), "abca");
    run.command(":rewind 2");
    assert_eq!(run.read("data.bin"), "abaa");
    run.command(":rewind 1");
    assert_eq!(run.read("data.bin"), "aaaa");
}

#[test]
fn restores_modified_times() {
    let mut run = Run::start(&[("a", "1")], "sleep 0.1\necho 2 > a\nfalse\n");
    let changed = fs::metadata(run.path().join("a"))
        .unwrap()
        .modified()
        .unwrap();
    run.command(":rewind 1");
    let restored = fs::metadata(run.path().join("a"))
        .unwrap()
        .modified()
        .unwrap();
    let script = fs::metadata(run.path().join("script.sh"))
        .unwrap()
        .modified()
        .unwrap();
    assert!(restored < changed);
    assert!(restored <= script);
}

#[test]
fn restores_variables() {
    let mut run = Run::start(
        &[],
        "count=1\ncount=$((count + 1))\necho \"$count\" >> log\n[ -f ready ]\necho \"done $count\" >> log\n",
    );
    run.command(":rewind 2");
    assert!(!run.path().join("log").exists());
    run.command(":continue");
    assert_eq!(run.read("log"), "2\n");
    fs::write(run.path().join("ready"), "").unwrap();
    let (code, output, dir) = run.finish(":retry");
    assert_eq!(code, 0, "{output}");
    assert!(output.contains("keeping your change to ready"), "{output}");
    assert_eq!(
        fs::read_to_string(dir.path().join("log")).unwrap(),
        "2\ndone 2\n"
    );
    assert!(!dir.path().join(".steprewind").exists());
}

#[test]
fn keeps_paused_edits() {
    let mut run = Run::start(
        &[("config", "old"), ("unused", "x")],
        "mkdir out\necho 1 > out/log\ngrep -q new config\necho 2 > out/log\nfalse\n",
    );
    fs::write(run.path().join("config"), "new").unwrap();
    fs::write(run.path().join("out/notes"), "mine").unwrap();
    fs::remove_file(run.path().join("unused")).unwrap();
    run.command(":retry");
    assert_eq!(run.read("out/log"), "2\n");
    run.command(":rewind 1");
    assert_eq!(run.read("config"), "new");
    assert_eq!(run.read("out/notes"), "mine");
    assert!(!run.path().join("out/log").exists());
    assert!(!run.path().join("unused").exists());
}

#[test]
fn skips_ignored_files() {
    let mut run = Run::start(
        &[(".steprewindignore", "cache/\n"), ("cache/a", "1")],
        "echo 2 > cache/a\nmkdir -p out/cache\necho 3 > out/cache/b\nfalse\n",
    );
    run.command(":rewind 1");
    assert_eq!(run.read("cache/a"), "2\n");
    assert_eq!(run.read("out/cache/b"), "3\n");
}

#[test]
fn restores_readonly_files() {
    let mut run = Run::start(
        &[("a", "1")],
        "chmod a-w a\nchmod u+w a\nrm a\necho new > a\nchmod a-w a\necho b > b\nchmod a-w b\nfalse\n",
    );
    run.command(":rewind 2");
    assert_eq!(run.read("a"), "1");
    assert!(
        fs::metadata(run.path().join("a"))
            .unwrap()
            .permissions()
            .readonly()
    );
    assert!(!run.path().join("b").exists());
    run.command(":rewind 1");
    assert!(
        !fs::metadata(run.path().join("a"))
            .unwrap()
            .permissions()
            .readonly()
    );
    let (_, output, dir) = run.finish(":quit");
    assert!(!dir.path().join(".steprewind").exists(), "{output}");
}

#[cfg(windows)]
#[test]
fn refuses_locked_files() {
    use std::os::windows::fs::OpenOptionsExt;

    let mut run = Run::start(&[("a", "1"), ("b", "1")], "echo 2 > a\necho 2 > b\nfalse\n");
    let lock = fs::File::options()
        .read(true)
        .share_mode(1)
        .open(run.path().join("b"))
        .unwrap();
    let output = run.command(":rewind 1");
    assert!(output.contains("in use by another program"), "{output}");
    assert_eq!(run.read("a"), "2\n");
    drop(lock);
    run.command(":rewind 1");
    assert_eq!(run.read("a"), "1");
    assert_eq!(run.read("b"), "1");
}

#[test]
fn continue_skips_failed_step() {
    let run = Run::start(&[], "echo 1 > a\nfalse\necho 2 > b\n");
    let (code, output, dir) = run.finish(":continue");
    assert_eq!(code, 0);
    assert!(output.contains("1 failed and skipped"), "{output}");
    assert!(dir.path().join("a").exists() && dir.path().join("b").exists());
}

#[test]
fn rewind_rejects_bad_steps() {
    let mut run = Run::start(&[], "true\nfalse\ntrue\n");
    assert!(
        run.command(":rewind 3")
            .contains("choose a step from 1 to 2")
    );
    assert!(
        run.command(":rewind 0")
            .contains("choose a step from 1 to 2")
    );
}

#[test]
fn removes_stale_snapshots() {
    let mut run = Run::start(&[("a", "1")], "false\n");
    run.child.kill().unwrap();
    run.child.wait().unwrap();
    assert!(run.path().join(".steprewind").exists());
    let status = Command::new(env!("CARGO_BIN_EXE_steprewind"))
        .args(["run", "script.sh"])
        .current_dir(run.path())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(!run.path().join(".steprewind").exists());
}

#[test]
fn refuses_home_folder() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("script.sh"), "true\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_steprewind"))
        .args(["run", "--workspace"])
        .arg(std::env::home_dir().unwrap())
        .arg("script.sh")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn saves_edited_step() {
    let mut run = Run::start(
        &[],
        "name=world\r\n# greet\r\ngrep missing \"$name\"\r\necho end >> log\r\n",
    );
    run.send(":edit");
    run.send("echo \"hi $name\" >> log");
    let (code, output, dir) = run.finish("y");
    assert_eq!(code, 0, "{output}");
    assert!(output.contains("saved script.sh"), "{output}");
    let read = |path: &str| fs::read_to_string(dir.path().join(path)).unwrap();
    assert_eq!(read("log"), "hi world\nend\n");
    assert_eq!(
        read("script.sh"),
        "name=world\r\n# greet\r\necho \"hi $name\" >> log\r\necho end >> log\r\n"
    );
}

fn edit_script(answer: Option<&str>) -> String {
    let mut run = Run::start(&[], "false\necho end\n");
    run.send(":e");
    run.send("true");
    if let Some(answer) = answer {
        run.send(answer);
    }
    let (code, _, dir) = run.close();
    assert_eq!(code, 0);
    fs::read_to_string(dir.path().join("script.sh")).unwrap()
}

#[test]
fn asks_to_save_edits() {
    assert_eq!(edit_script(Some("")), "true\necho end\n");
    assert_eq!(edit_script(Some("n")), "false\necho end\n");
}

#[test]
fn drops_edits_on_eof() {
    assert_eq!(edit_script(None), "false\necho end\n");
}

#[test]
fn accepts_short_commands() {
    let mut run = Run::start(&[], "echo 1 >> log\n[ -f ready ]\necho 2 >> log\n");
    assert!(run.command(":s").contains("line 3"));
    assert!(run.command(":h").contains(":rewind <n>"));
    run.command(":rw 1");
    assert!(!run.path().join("log").exists());
    run.command(":c");
    run.command(":r");
    assert_eq!(run.read("log"), "1\n");
    assert_eq!(run.finish(":q").0, 1);
}

#[test]
fn keeps_changed_script() {
    let mut run = Run::start(&[], "false\n");
    fs::write(run.path().join("script.sh"), "echo mine\n").unwrap();
    run.send(":edit");
    run.send("true");
    let (_, output, dir) = run.finish("y");
    assert!(output.contains("changed during the run"), "{output}");
    let script = fs::read_to_string(dir.path().join("script.sh")).unwrap();
    assert_eq!(script, "echo mine\n");
}

#[test]
fn rejects_bad_edits() {
    let mut run = Run::start(&[], "false\n");
    run.send(":edit");
    let output = run.command("if true; then");
    assert!(output.contains("syntax error"), "{output}");
    let (code, output, _) = run.finish("q");
    assert_eq!(code, 1);
    assert!(!output.contains("save to"), "{output}");
}

#[test]
fn edits_blocks_in_editor() {
    let mut run = Run::with_editor(
        &[],
        "for i in 1 2; do\n  echo $i >> log\n  flase\ndone\necho end >> log\n",
        "perl -pi -e s/flase/true/",
    );
    run.send(":edit");
    let (code, output, dir) = run.finish("yes");
    assert_eq!(code, 0, "{output}");
    let read = |path: &str| fs::read_to_string(dir.path().join(path)).unwrap();
    assert_eq!(read("log"), "1\n2\nend\n");
    assert!(read("script.sh").contains("\n  true\ndone\n"));
}

#[test]
fn no_colour_when_piped() {
    let mut run = Run::start(&[], "false\n");
    let output = run.command(":help") + &run.command(":steps") + &run.command(":rewind 1");
    let (_, rest, _) = run.finish(":continue");
    assert!(!(output + &rest).contains('\u{1b}'));
}

#[cfg(unix)]
fn edit_with(programs: &[&str]) -> String {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let bin = TempDir::new().unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let bash = std::env::split_paths(&path)
        .map(|dir| dir.join("bash"))
        .find(|program| program.is_file())
        .unwrap();
    symlink(&bash, bin.path().join("bash")).unwrap();
    for name in programs {
        let program = bin.path().join(name);
        let source = format!(
            "#!{}\nprintf 'for i in 1; do\\n  echo {name} > used\\ndone\\n' > \"$1\"\n",
            bash.display()
        );
        fs::write(&program, source).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut run = Run::with_env(
        &[],
        "for i in 1; do\n  false\ndone\n",
        &[("PATH", bin.path().to_str().unwrap())],
    );
    run.send(":edit");
    let (_, output, dir) = run.close();
    fs::read_to_string(dir.path().join("used")).unwrap_or(output)
}

#[cfg(unix)]
#[test]
fn picks_default_editor() {
    assert_eq!(edit_with(&["editor", "nano", "vi"]), "editor\n");
    assert_eq!(edit_with(&["nano", "vi"]), "nano\n");
    assert_eq!(edit_with(&["vi"]), "vi\n");
    assert!(edit_with(&[]).contains("no editor found"));
}

fn diff_lines(output: &str) -> Vec<&str> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix("  "))
        .collect()
}

#[test]
fn diff_shows_changes() {
    let mut run = Run::start(
        &[("edited.txt", "one\n"), ("old/deep.txt", "x\n")],
        "KEEP=1\nCOUNT=1 LABEL=old\n{ echo two >> edited.txt; rm -r old; mkdir -p new/empty; echo x > new/a; COUNT=2; unset LABEL; }\ntrue\nfalse\n",
    );
    assert_eq!(
        diff_lines(&run.command(":diff 2")),
        ["+ $COUNT: \"1\"", "+ $LABEL: \"old\""]
    );
    assert_eq!(
        diff_lines(&run.command(":d 3")),
        [
            "~ edited.txt",
            "+ new/a",
            "+ new/empty",
            "- old/deep.txt",
            "~ $COUNT: \"1\" -> \"2\"",
            "- $LABEL",
        ]
    );
    assert_eq!(
        diff_lines(&run.command(":diff 4")),
        ["no files or variables changed"]
    );
}

#[test]
fn diff_shows_failed_step() {
    let mut run = Run::start(
        &[],
        "A=1\nset -e\nif true; then\n  A=2\n  echo x > made\n  false\nfi\n",
    );
    let output = run.command(":diff");
    assert!(output.contains("step 3/3 if true; then"), "{output}");
    assert_eq!(diff_lines(&output), ["+ made", "~ $A: \"1\" -> \"2\""]);
}

#[test]
fn diff_multiline_and_arrays() {
    let mut run = Run::start(
        &[],
        "TEXT=$'a\\nb'\nLIST=(1 2)\nTEXT=$'a\\nc' LIST[1]=3\nexport TEXT\nfalse\n",
    );
    let output = run.command(":diff 3");
    let lines = diff_lines(&output);
    assert_eq!(lines.len(), 2, "{output}");
    assert!(lines[0].starts_with("~ $LIST: "), "{output}");
    assert!(lines[1].starts_with("~ $TEXT: "), "{output}");
    let output = run.command(":diff 4");
    assert!(output.contains("declare -x TEXT="), "{output}");
}

#[test]
fn diff_ignores_same_content() {
    let mut run = Run::start(
        &[("a.txt", "same\n")],
        "echo same > a.txt\ntrue\necho new > b.txt\nfalse\n",
    );
    assert_eq!(
        diff_lines(&run.command(":diff 1")),
        ["no files or variables changed"]
    );
    run.command(":rewind 2");
    run.command(":continue");
    assert_eq!(
        diff_lines(&run.command(":diff 1")),
        ["no files or variables changed"]
    );
    assert_eq!(diff_lines(&run.command(":diff 3")), ["+ b.txt"]);
}

#[test]
fn diff_rejects_bad_steps() {
    let mut run = Run::start(&[], "true\nfalse\ntrue\n");
    assert!(run.command(":diff 3").contains("choose a step from 1 to 2"));
    assert!(run.command(":diff 0").contains("choose a step from 1 to 2"));
    assert!(run.command(":diff x").contains("usage: :diff [n]"));
}

#[test]
fn stops_at_breakpoints() {
    let mut run = Run::with_breakpoints("A=1\necho x > made\nA=2\necho $A > end\n", "2,4");
    assert!(!run.path().join("made").exists());
    assert!(run.command(":diff").contains("+ $A: \"1\""));
    assert!(run.command(":diff 2").contains("choose a step from 1 to 1"));

    let output = run.command(":continue");
    assert!(output.contains("stopped before step 4/4"), "{output}");
    assert!(run.path().join("made").exists());
    assert!(!run.path().join("end").exists());

    let output = run.command(":rewind 1");
    assert!(output.contains("back to before step 1"), "{output}");
    let output = run.command(":continue");
    assert!(output.contains("stopped before step 2/4"), "{output}");
    run.command(":continue");
    let (code, output, dir) = run.finish(":continue");
    assert_eq!(code, 0, "{output}");
    assert!(output.contains("all 4 steps finished"), "{output}");
    assert_eq!(fs::read_to_string(dir.path().join("end")).unwrap(), "2\n");
}

#[test]
fn quit_runs_exit_trap() {
    let run = Run::with_breakpoints("trap 'echo x > cleaned' EXIT\necho x > made\n", "2");
    let (code, _, dir) = run.finish(":quit");
    assert_eq!(code, 1);
    assert!(dir.path().join("cleaned").exists());
    assert!(!dir.path().join("made").exists());
}

#[test]
fn diff_before_first_step() {
    let mut run = Run::with_breakpoints("true\n", "1");
    assert!(run.command(":diff").contains("no step has run yet"));
}

#[test]
fn edits_at_breakpoint() {
    let mut run = Run::with_breakpoints("true\necho one > out\n", "2");
    run.send(":edit");
    let (code, output, dir) = run.finish("echo two > out");
    assert_eq!(code, 0, "{output}");
    assert_eq!(fs::read_to_string(dir.path().join("out")).unwrap(), "two\n");
}

#[test]
fn continue_adds_breakpoints() {
    for command in [":c --break 3,5", ":c --break=3 --break 5"] {
        let mut run = Run::start(&[], "false\necho two > two\ntrue\necho four > four\ntrue\n");

        assert!(run.command(command).contains("stopped before step 3/5"));
        assert_eq!(run.read("two"), "two\n");
        assert!(!run.path().join("four").exists());

        assert!(run.command(":c").contains("stopped before step 5/5"));
        assert_eq!(run.read("four"), "four\n");

        run.command(":rw 2");
        assert!(run.command(":c").contains("stopped before step 3/5"));
    }
}

#[test]
fn breaks_after_skipped_step() {
    let mut run = Run::start(&[], "false\necho two > two\n");

    assert!(
        run.command(":c --break 2")
            .contains("stopped before step 2/2")
    );
    assert!(!run.path().join("two").exists());

    let (_, _, dir) = run.finish(":c");
    assert!(dir.path().join("two").exists());
}

#[test]
fn continue_rejects_bad_breakpoints() {
    let mut run = Run::start(&[], "true\nfalse\ntrue\n");

    for command in [":c --break 1", ":c --break 2", ":c --break 4"] {
        assert!(run.command(command).contains("choose a step from 3 to 3"));
    }
    for command in [":c 3", ":c --break", ":c --break x", ":c --breaks 3"] {
        assert!(run.command(command).contains("usage: :continue"));
    }

    let mut run = Run::start(&[], "false\n");
    assert!(
        run.command(":c --break 1")
            .contains("this is the last step")
    );
}

#[test]
fn rejects_bad_breakpoints() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("script.sh"), "echo x > made\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_steprewind"))
        .args(["run", "--break", "2", "script.sh"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("choose a step from 1 to 1"));
    assert!(!dir.path().join("made").exists());
}

fn start_keep(files: &[(&str, &str)], source: &str) -> Run {
    Run::with_options(files, source, &["--keep"], &[])
}

fn gc(dir: &Path) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_steprewind"))
        .arg("gc")
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn keeps_snapshots() {
    let run = start_keep(
        &[("notes", "old"), ("docs/guide", "text")],
        "echo new > notes\nrm docs/guide\nA=1\nfalse\n",
    );
    let (code, output, dir) = run.finish(":q");
    assert_eq!(code, 1);
    assert!(output.contains("kept the files from before each step"));

    let kept = dir.path().join(".steprewind/kept-1");
    let read = |path: &str| fs::read_to_string(kept.join(path)).unwrap();
    assert_eq!(read("step-1/notes"), "old");
    assert_eq!(read("step-1/docs/guide"), "text");
    assert_eq!(read("step-2/notes"), "new\n");
    assert_eq!(read("step-2/docs/guide"), "text");
    assert!(kept.join("steps-3-to-4/docs").is_dir());
    assert!(!kept.join("steps-3-to-4/docs/guide").exists());
    assert_eq!(fs::read_dir(&kept).unwrap().count(), 3);

    let names = fs::read_dir(dir.path().join(".steprewind")).unwrap();
    assert_eq!(names.count(), 2);
}

#[test]
fn later_runs_keep_snapshots() {
    let (_, _, dir) = start_keep(&[], "false\n").finish(":q");
    for (options, kept_count) in [(vec!["run"], 1), (vec!["run", "--keep"], 2)] {
        let output = Command::new(env!("CARGO_BIN_EXE_steprewind"))
            .args(options)
            .arg("script.sh")
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains("saved 1 files"));
        for number in 1..=kept_count {
            let kept = dir.path().join(format!(".steprewind/kept-{number}"));
            assert!(kept.join("step-1/script.sh").exists());
        }
    }

    assert_eq!(gc(dir.path()), "removed 2 saved runs\n");
    assert!(!dir.path().join(".steprewind").exists());
    assert_eq!(gc(dir.path()), "no saved runs to remove\n");
}

#[test]
fn gc_removes_killed_runs() {
    let mut run = Run::start(&[], "false\n");
    run.child.kill().unwrap();
    run.child.wait().unwrap();

    assert_eq!(gc(run.path()), "removed 1 saved run\n");
    assert!(!run.path().join(".steprewind").exists());
}

#[test]
fn gc_skips_running_scripts() {
    let mut run = Run::start(&[("a", "old")], "echo new > a\nfalse\n");

    let output = gc(run.path());
    assert_eq!(output, "no saved runs to remove\nleft 1 still running\n");

    run.command(":rw 1");
    assert_eq!(run.read("a"), "old");
}

#[test]
fn restores_redirections() {
    let mut run = Run::start(&[], "echo a\nexec > log\necho b\nfalse\n");
    run.command(":rewind 2");
    let (_, _, dir) = run.finish(":continue\n:continue");
    let log = fs::read_to_string(dir.path().join("log")).unwrap();
    assert_eq!(log, "b\n");
}

#[test]
fn restores_readonly_folders() {
    let mut run = Run::start(
        &[("a/b", "1")],
        "chmod 500 a\nmkdir new\necho x > new/x\nchmod 400 new/x\nchmod 500 new\nfalse\n",
    );
    run.command(":rewind 1");
    assert!(!run.path().join("new").exists());
    fs::write(run.path().join("a/c"), "2").unwrap();
}

#[cfg(unix)]
#[test]
fn restores_folder_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let mut run = Run::start(&[("a/b", "1")], "chmod 750 a\nchmod 500 a\nfalse\n");
    run.command(":rewind 2");
    let mode = fs::metadata(run.path().join("a"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o750);
}
