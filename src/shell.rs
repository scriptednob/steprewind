use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

pub struct Shell {
    program: PathBuf,
    path: Option<OsString>,
}

impl Shell {
    pub fn find(requested: Option<PathBuf>) -> Result<Self> {
        let program = match requested {
            Some(program) if program.is_file() => program,
            Some(program) => bail!("shell not found: {}", program.display()),
            None => default_shell()?,
        };
        let path = search_path(&program)?;
        Ok(Self { program, path })
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.env_remove("BASH_ENV");
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        command
    }

    pub fn tool(&self, name: &str) -> Command {
        let mut command = Command::new(name);
        command.env("PATH", self.search_path());
        command
    }

    pub fn search_path(&self) -> OsString {
        self.path
            .clone()
            .or_else(|| env::var_os("PATH"))
            .unwrap_or_default()
    }
}

#[cfg(windows)]
fn default_shell() -> Result<PathBuf> {
    let from_path = env::var_os("PATH")
        .map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|dir| dir.join("git.exe").is_file())
        .find_map(|dir| git_root(&dir));

    let from_install_dir = || {
        [
            ("ProgramFiles", "Git"),
            ("LOCALAPPDATA", "Programs\\Git"),
            ("ProgramFiles(x86)", "Git"),
        ]
        .into_iter()
        .filter_map(|(variable, dir)| Some(PathBuf::from(env::var_os(variable)?).join(dir)))
        .find_map(|dir| git_root(&dir))
    };

    from_path
        .or_else(from_install_dir)
        .map(|root| root.join("usr\\bin\\bash.exe"))
        .context("Git for Windows is required, install it from https://gitforwindows.org or pass --shell")
}

#[cfg(windows)]
fn git_root(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|dir| dir.join("usr\\bin\\bash.exe").is_file())
        .map(Path::to_path_buf)
}

#[cfg(windows)]
fn search_path(program: &Path) -> Result<Option<OsString>> {
    let Some(root) = git_root(program) else {
        return Ok(None);
    };
    let current = env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = env::split_paths(&current).collect();
    for dir in ["usr\\bin", "mingw64\\bin"] {
        let dir = root.join(dir);
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.insert(0, dir);
        }
    }
    Ok(Some(env::join_paths(dirs)?))
}

#[cfg(not(windows))]
fn default_shell() -> Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .map(|dir| dir.join("bash"))
        .find(|program| program.is_file())
        .context("bash is required, install it or pass --shell")
}

#[cfg(not(windows))]
fn search_path(_program: &Path) -> Result<Option<OsString>> {
    Ok(None)
}
