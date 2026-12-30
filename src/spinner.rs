use std::fmt::Display;
use std::io::{self, IsTerminal, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use anstream::{eprint, eprintln};

use crate::style::{MUTED, STEP};

const FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const DELAY: Duration = Duration::from_millis(150);
const INTERVAL: Duration = Duration::from_millis(80);

static DRAWN_WIDTH: Mutex<usize> = Mutex::new(0);

pub fn show<T>(message: &str, work: impl FnOnce() -> T) -> T {
    if !io::stderr().is_terminal() {
        return work();
    }
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || spin(message, &receiver));
        let result = work();
        drop(sender);
        result
    })
}

pub fn print_above(line: impl Display) {
    let mut width = drawn_width();
    erase(&mut width);
    eprintln!("{line}");
}

fn spin(message: &str, finished: &Receiver<()>) {
    let mut wait = DELAY;
    for frame in FRAMES.iter().cycle() {
        if finished.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
            break;
        }
        let mut width = drawn_width();
        eprint!("\r{STEP}{frame}{STEP:#} {MUTED}{message}{MUTED:#}");
        let _ = io::stderr().flush();
        *width = message.chars().count() + 2;
        wait = INTERVAL;
    }
    erase(&mut drawn_width());
}

fn erase(width: &mut usize) {
    if *width > 0 {
        eprint!("\r{:1$}\r", "", *width);
        let _ = io::stderr().flush();
        *width = 0;
    }
}

fn drawn_width() -> MutexGuard<'static, usize> {
    DRAWN_WIDTH.lock().unwrap_or_else(PoisonError::into_inner)
}
