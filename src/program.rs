use anyhow::Result;

use crate::diff::Variables;
use crate::parser::Step;

#[derive(Clone, Copy)]
pub enum Outcome {
    Completed { code: i32, failed: bool },
    Exited { code: i32 },
    Replaced { code: i32 },
}

pub trait Program {
    type State: Clone;

    fn name(&self) -> &str;
    fn state(&self) -> Result<Self::State>;
    fn restore_state(&mut self, state: &Self::State) -> Result<()>;
    fn variables(&self, state: &Self::State) -> Result<Variables>;
    fn reason_to_pause(&self, step: &Step) -> Option<String>;
    fn run_step(&mut self, step: &Step) -> Result<Outcome>;
    fn finish(&mut self, code: i32) -> Result<i32>;
    fn check_command(&self, step: &Step, command: &str) -> Result<()>;
    fn write_commands(&self, steps: &[Step]) -> Result<()>;
}
