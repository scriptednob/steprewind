use std::io::{self, IsTerminal, Write};

use anyhow::Result;
use rustyline::DefaultEditor;
use rustyline::error::ReadlineError;

pub enum Action {
    Steps,
    Rewind(usize),
    Retry,
    Edit,
    Continue,
    Quit,
}

const HELP: &str = "  :s,  :steps       list the steps
  :rw, :rewind <n>  restore files and variables to before step n
  :r,  :retry       rewind the current step and run it again
  :e,  :edit        change the current step, then rewind it and run it
  :c,  :continue    run from the current position
  :q,  :quit        stop and leave the files as they are
  :h,  :help        show this list";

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
            let line = match self.read(&format!("steprewind({step})> "), "")? {
                Input::Line(line) => line,
                Input::Interrupted => {
                    eprintln!("type :quit to stop");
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
                ("rewind" | "rw", [number]) => match number.parse() {
                    Ok(number) => return Ok(Action::Rewind(number)),
                    Err(_) => eprintln!("usage: :rewind <n>"),
                },
                ("rewind" | "rw", _) => eprintln!("usage: :rewind <n>"),
                ("retry" | "r", []) => return Ok(Action::Retry),
                ("edit" | "e", []) => return Ok(Action::Edit),
                ("continue" | "c", []) => return Ok(Action::Continue),
                ("quit" | "q", []) => return Ok(Action::Quit),
                ("help" | "h", []) => eprintln!("{HELP}"),
                _ => eprintln!("unknown command, type :help"),
            }
        }
    }

    pub fn edit_line(&mut self, text: &str) -> Result<String> {
        match self.read("edit> ", text)? {
            Input::Line(line) => Ok(line),
            Input::Interrupted | Input::End => Ok(text.to_owned()),
        }
    }

    pub fn confirm(&mut self, question: &str) -> Result<bool> {
        match self.read(&format!("{question} [Y/n] "), "")? {
            Input::Line(line) => {
                let answer = line.trim().to_lowercase();
                Ok(matches!(answer.as_str(), "" | "y" | "yes"))
            }
            Input::Interrupted | Input::End => Ok(false),
        }
    }

    pub fn wait_for_enter(&mut self, message: &str) -> Result<bool> {
        Ok(matches!(self.read(message, "")?, Input::Line(_)))
    }

    fn read(&mut self, prompt: &str, initial: &str) -> Result<Input> {
        let Some(editor) = &mut self.editor else {
            return read_plain(prompt);
        };
        match editor.readline_with_initial(prompt, (initial, "")) {
            Ok(line) => Ok(Input::Line(line)),
            Err(ReadlineError::Interrupted) => Ok(Input::Interrupted),
            Err(ReadlineError::Eof) => Ok(Input::End),
            Err(error) => Err(error.into()),
        }
    }
}

fn read_plain(prompt: &str) -> Result<Input> {
    eprint!("{prompt}");
    io::stderr().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        eprintln!();
        return Ok(Input::End);
    }
    Ok(Input::Line(line.trim_end_matches(['\r', '\n']).to_owned()))
}
