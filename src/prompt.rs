use std::io::{self, IsTerminal, Write};

use anstream::{eprint, eprintln};
use anstyle::Style;
use anyhow::Result;
use rustyline::DefaultEditor;
use rustyline::error::ReadlineError;

use crate::style::{NOTICE, QUESTION, STEP};

pub enum Action {
    Steps,
    Diff(Option<usize>),
    Rewind(usize),
    Retry,
    Edit,
    Continue(Vec<usize>),
    Quit,
}

const HELP: [(&str, &str, &str); 8] = [
    (":s", ":steps", "list the steps"),
    (
        ":d",
        ":diff [n]",
        "show the files and variables step n changed",
    ),
    (
        ":rw",
        ":rewind <n>",
        "restore files and variables to before step n",
    ),
    (":r", ":retry", "rewind the current step and run it again"),
    (
        ":e",
        ":edit",
        "change the current step, then rewind it and run it",
    ),
    (
        ":c",
        ":continue [--break n]",
        "run from the current position (skips a failed step)",
    ),
    (":q", ":quit", "stop and leave the files as they are"),
    (":h", ":help", "show this list"),
];

enum Input {
    Line(String),
    Interrupted,
    End,
}

pub struct Prompt {
    editor: Option<DefaultEditor>,
}

impl Prompt {
    pub fn new() -> Result<Self> {
        let is_interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
        let editor = is_interactive.then(DefaultEditor::new).transpose()?;
        Ok(Self { editor })
    }

    pub fn read_action(&mut self, step: usize) -> Result<Action> {
        loop {
            let line = match self.read(&format!("steprewind({step})> "), STEP, "")? {
                Input::Line(line) => line,
                Input::Interrupted => {
                    eprintln!("{NOTICE}type :quit to stop{NOTICE:#}");
                    continue;
                }
                Input::End => return Ok(Action::Quit),
            };
            if let Some(editor) = &mut self.editor
                && !line.trim().is_empty()
            {
                editor.add_history_entry(line.trim())?;
            }

            let words: Vec<&str> = line.split_whitespace().collect();
            let Some((name, args)) = words.split_first() else {
                continue;
            };
            match (name.trim_start_matches(':'), args) {
                ("steps" | "s", []) => return Ok(Action::Steps),
                ("diff" | "d", []) => return Ok(Action::Diff(None)),
                ("diff" | "d", [number]) => match number.parse() {
                    Ok(number) => return Ok(Action::Diff(Some(number))),
                    Err(_) => eprintln!("{NOTICE}usage: :diff [n]{NOTICE:#}"),
                },
                ("diff" | "d", _) => eprintln!("{NOTICE}usage: :diff [n]{NOTICE:#}"),
                ("rewind" | "rw", [number]) => match number.parse() {
                    Ok(number) => return Ok(Action::Rewind(number)),
                    Err(_) => eprintln!("{NOTICE}usage: :rewind <n>{NOTICE:#}"),
                },
                ("rewind" | "rw", _) => eprintln!("{NOTICE}usage: :rewind <n>{NOTICE:#}"),
                ("retry" | "r", []) => return Ok(Action::Retry),
                ("edit" | "e", []) => return Ok(Action::Edit),
                ("continue" | "c", args) => match parse_breakpoints(args) {
                    Some(breakpoints) => return Ok(Action::Continue(breakpoints)),
                    None => eprintln!("{NOTICE}usage: :continue [--break n]{NOTICE:#}"),
                },
                ("quit" | "q", []) => return Ok(Action::Quit),
                ("help" | "h", []) => print_help(),
                _ => eprintln!("{NOTICE}unknown command, type :help{NOTICE:#}"),
            }
        }
    }

    pub fn edit_line(&mut self, text: &str) -> Result<String> {
        match self.read("edit> ", QUESTION, text)? {
            Input::Line(line) => Ok(line),
            Input::Interrupted | Input::End => Ok(text.to_owned()),
        }
    }

    pub fn confirm(&mut self, question: &str, default: bool) -> Result<bool> {
        let choices = if default { "[Y/n]" } else { "[y/N]" };
        match self.read(&format!("{question} {choices} "), QUESTION, "")? {
            Input::Line(line) => {
                let answer = line.trim().to_lowercase();
                Ok(match answer.as_str() {
                    "" => default,
                    answer => matches!(answer, "y" | "yes"),
                })
            }
            Input::Interrupted | Input::End => Ok(false),
        }
    }

    pub fn wait_for_enter(&mut self, message: &str) -> Result<bool> {
        Ok(matches!(self.read(message, QUESTION, "")?, Input::Line(_)))
    }

    fn read(&mut self, prompt: &str, style: Style, initial: &str) -> Result<Input> {
        let Some(editor) = &mut self.editor else {
            return read_plain(prompt, style);
        };
        let styled = format!("{style}{prompt}{style:#}");
        match editor.readline_with_initial(&(prompt, styled), (initial, "")) {
            Ok(line) => Ok(Input::Line(line)),
            Err(ReadlineError::Interrupted) => Ok(Input::Interrupted),
            Err(ReadlineError::Eof) => Ok(Input::End),
            Err(error) => Err(error.into()),
        }
    }
}

fn parse_breakpoints(args: &[&str]) -> Option<Vec<usize>> {
    let mut breakpoints = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let steps = match arg.strip_prefix("--break")? {
            "" => args.next()?,
            value => value.strip_prefix('=')?,
        };
        for step in steps.split(',') {
            breakpoints.push(step.parse().ok()?);
        }
    }
    Some(breakpoints)
}

fn print_help() {
    for (short, long, description) in HELP {
        let short = format!("{short},");
        eprintln!("  {STEP}{short:<4} {long:<21}{STEP:#}  {description}");
    }
}

fn read_plain(prompt: &str, style: Style) -> Result<Input> {
    eprint!("{style}{prompt}{style:#}");
    io::stderr().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        eprintln!();
        return Ok(Input::End);
    }
    Ok(Input::Line(line.trim_end_matches(['\r', '\n']).to_owned()))
}
