use anstyle::{AnsiColor, Style};

pub const STEP: Style = AnsiColor::Cyan.on_default().bold();
pub const TITLE: Style = Style::new().bold();
pub const SUCCESS: Style = AnsiColor::Green.on_default().bold();
pub const FAILURE: Style = AnsiColor::Red.on_default().bold();
pub const NOTICE: Style = AnsiColor::Yellow.on_default();
pub const QUESTION: Style = AnsiColor::Yellow.on_default().bold();
pub const MUTED: Style = AnsiColor::BrightBlack.on_default();
