use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::parser::forward_slashes;
use crate::prompt::Prompt;
use crate::shell::Shell;

#[cfg(not(windows))]
const DEFAULT_EDITORS: [&str; 3] = ["editor", "nano", "vi"];

pub fn edit(shell: &Shell, prompt: &mut Prompt, text: &str) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("step.sh");
    fs::write(&path, format!("{text}\n"))?;

    let editor = find_editor()?;
    let status = editor_command(shell, &editor, &path)
        .status()
        .with_context(|| format!("cannot start {}", editor.display()))?;
    if !status.success() {
        bail!("{} exited with an error", editor.display());
    }
    if is_notepad(&editor)
        && !prompt.wait_for_enter("save the file in Notepad, then press Enter here ")?
    {
        return Ok(text.to_owned());
    }

    let edited = fs::read_to_string(&path)?;
    Ok(edited.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

fn find_editor() -> Result<OsString> {
    ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(env::var_os)
        .find(|editor| !editor.is_empty())
        .or_else(default_editor)
        .context("no editor found, set EDITOR to the one you want to use")
}

#[cfg(windows)]
fn default_editor() -> Option<OsString> {
    Some(OsString::from("notepad"))
}

#[cfg(not(windows))]
fn default_editor() -> Option<OsString> {
    let path = env::var_os("PATH")?;
    DEFAULT_EDITORS.iter().find_map(|name| {
        env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|program| program.is_file())
            .map(OsString::from)
    })
}

fn is_notepad(editor: &OsString) -> bool {
    cfg!(windows)
        && Path::new(editor)
            .file_stem()
            .is_some_and(|name| name.eq_ignore_ascii_case("notepad"))
}

fn editor_command(shell: &Shell, editor: &OsString, path: &Path) -> Command {
    if is_notepad(editor) || Path::new(editor).is_file() {
        let mut command = Command::new(editor);
        command.arg(path);
        return command;
    }
    let mut command = shell.command();
    command
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "eval \"$1 \\\"\\$2\\\"\"",
            "editor",
        ])
        .arg(editor)
        .arg(forward_slashes(path));
    command
}
