use std::collections::BTreeMap;
use std::path::Path;

use anstream::eprintln;
use anstyle::Style;

use crate::parser::forward_slashes;
use crate::style::{FAILURE, MUTED, NOTICE, SUCCESS};

const MAX_LINES: usize = 20;
const MAX_VALUE_LENGTH: usize = 60;

pub type Variables = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Added,
    Modified,
    Removed,
}

impl Change {
    pub fn between<T>(before: Option<&T>, after: Option<&T>) -> Option<Self> {
        match (before, after) {
            (None, Some(_)) => Some(Self::Added),
            (Some(_), Some(_)) => Some(Self::Modified),
            (Some(_), None) => Some(Self::Removed),
            (None, None) => None,
        }
    }

    fn marker(self) -> (char, Style) {
        match self {
            Self::Added => ('+', SUCCESS),
            Self::Modified => ('~', NOTICE),
            Self::Removed => ('-', FAILURE),
        }
    }
}

pub fn print_files<'a>(changes: impl Iterator<Item = (Change, &'a Path)>) {
    print_lines(changes.map(|(change, path)| (change, forward_slashes(path))));
}

pub fn print_variables(before: &Variables, after: &Variables) -> bool {
    let changes = compare_variables(before, after);
    let has_changed = !changes.is_empty();
    print_lines(changes.into_iter());
    has_changed
}

fn compare_variables(before: &Variables, after: &Variables) -> Vec<(Change, String)> {
    let mut names: Vec<&String> = before.keys().chain(after.keys()).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter_map(|name| {
            let (old, new) = (before.get(name), after.get(name));
            if old == new {
                return None;
            }
            let change = Change::between(old, new)?;
            Some((change, describe(name, old, new)))
        })
        .collect()
}

fn describe(name: &str, old: Option<&String>, new: Option<&String>) -> String {
    let sign = if name.contains('.') { "" } else { "$" };
    match (old, new) {
        (Some(old), Some(new)) if value(old) == value(new) => {
            format!("{sign}{name}: {} -> {}", shorten(old), shorten(new))
        }
        (Some(old), Some(new)) => {
            format!(
                "{sign}{name}: {} -> {}",
                shorten(value(old)),
                shorten(value(new))
            )
        }
        (None, Some(new)) => format!("{sign}{name}: {}", shorten(value(new))),
        _ => format!("{sign}{name}"),
    }
}

fn value(declaration: &str) -> &str {
    declaration
        .split_once('=')
        .map_or("(no value)", |(_, value)| value)
}

fn shorten(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let short: String = line.chars().take(MAX_VALUE_LENGTH).collect();
    if short.len() < text.len() {
        format!("{short}...")
    } else {
        short
    }
}

fn print_lines(lines: impl Iterator<Item = (Change, String)>) {
    let mut hidden = 0;
    for (index, (change, text)) in lines.enumerate() {
        if index >= MAX_LINES {
            hidden += 1;
            continue;
        }
        let (marker, style) = change.marker();
        eprintln!("  {style}{marker}{style:#} {text}");
    }
    if hidden > 0 {
        eprintln!("  {MUTED}and {hidden} more{MUTED:#}");
    }
}
