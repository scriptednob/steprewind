use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::parser::forward_slashes;
use crate::prompt::Prompt;
use crate::shell::Shell;

const DEFAULT_EDITOR: &str = if cfg!(windows) { "notepad" } else { "vi" };

pub fn edit(shell: &Shell, prompt: &mut Prompt, text: &str) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("step.sh");
    fs::write(&path, format!("{text}\n"))?;

    let chosen = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(env::var_os)
        .find(|editor| !editor.is_empty());
    let has_chosen = chosen.is_some();
    let editor = chosen.unwrap_or_else(|| OsString::from(DEFAULT_EDITOR));

    let status = editor_command(shell, &editor, &path)
        .status()
        .with_context(|| format!("cannot start {}", editor.display()))?;
    if !status.success() {
        bail!("{} exited with an error", editor.display());
    }
    if cfg!(windows)
        && !has_chosen
        && !prompt.wait_for_enter("save the file in Notepad, then press Enter here ")?
    {
        return Ok(text.to_owned());
    }

    let edited = fs::read_to_string(&path)?;
    Ok(edited.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

fn editor_command(shell: &Shell, editor: &OsString, path: &Path) -> Command {
    if editor == DEFAULT_EDITOR || Path::new(editor).is_file() {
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
