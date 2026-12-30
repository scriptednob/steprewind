use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::shell::Shell;
use crate::yaml;

const NEEDS_GITHUB: [&str; 9] = [
    "actions/attest",
    "actions/attest-build-provenance",
    "actions/cache",
    "actions/configure-pages",
    "actions/dependency-review-action",
    "actions/deploy-pages",
    "actions/download-artifact",
    "actions/upload-artifact",
    "actions/upload-pages-artifact",
];

pub enum Reference {
    Local(PathBuf),
    Docker,
    Remote {
        repository: String,
        directory: PathBuf,
        version: String,
    },
}

impl Reference {
    pub fn parse(action: &str) -> Result<Self> {
        if action.starts_with("docker://") {
            return Ok(Self::Docker);
        }
        if action.starts_with("./") || action.starts_with(".\\") {
            return Ok(Self::Local(PathBuf::from(action)));
        }
        let is_safe = |text: &str| {
            !text.is_empty()
                && !text.starts_with('-')
                && text.split('/').all(|part| part != "..")
                && text
                    .chars()
                    .all(|character| character.is_alphanumeric() || "._-/+".contains(character))
        };
        let (path, version) = action
            .split_once('@')
            .filter(|(path, version)| is_safe(path) && is_safe(version))
            .with_context(|| {
                format!("{action} is not a valid action, expected owner/name@version")
            })?;
        let mut parts = path.splitn(3, '/');
        let (Some(owner), Some(name)) = (parts.next(), parts.next()) else {
            bail!("{action} is not a valid action, expected owner/name@version");
        };
        Ok(Self::Remote {
            repository: format!("{owner}/{name}"),
            directory: parts.next().unwrap_or_default().into(),
            version: version.to_owned(),
        })
    }

    pub fn is_downloaded(&self) -> bool {
        matches!(self, Self::Remote { .. })
            && !self.needs_github()
            && !self.is_checkout()
            && !self.replaces_installed_python()
    }

    pub fn needs_github(&self) -> bool {
        NEEDS_GITHUB.iter().any(|name| self.is_named(name))
    }

    pub fn is_checkout(&self) -> bool {
        self.is_named("actions/checkout")
    }

    pub fn replaces_installed_python(&self) -> bool {
        cfg!(windows) && self.is_named("actions/setup-python")
    }

    fn is_named(&self, name: &str) -> bool {
        matches!(self, Self::Remote { repository, .. } if repository.eq_ignore_ascii_case(name))
    }
}

pub struct Action {
    pub directory: PathBuf,
    pub data: Value,
}

impl Action {
    pub fn load(directory: PathBuf) -> Result<Self> {
        for name in ["action.yml", "action.yaml"] {
            let path = directory.join(name);
            if path.is_file() {
                let source = fs::read_to_string(&path)?.replace("\r\n", "\n");
                let data = yaml::parse(&source)
                    .with_context(|| format!("cannot read {}", path.display()))?;
                return Ok(Self { directory, data });
            }
        }
        if directory.join("Dockerfile").is_file() {
            bail!("this action runs in Docker, which steprewind cannot do");
        }
        bail!("no action.yml in {}", directory.display());
    }
}

pub fn download(shell: &Shell, url: &str, version: &str, target: &Path) -> Result<()> {
    fs::create_dir_all(target)?;
    let git = |args: &[&str]| -> Command {
        let mut command = shell.tool("git");
        command
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "advice.detachedHead=false",
            ])
            .args(args)
            .current_dir(target)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .stdin(Stdio::null());
        command
    };
    for args in [
        &["init", "-q"][..],
        &["fetch", "-q", "--depth", "1", "--", url, version],
        &["checkout", "-q", "FETCH_HEAD"],
    ] {
        let output = git(args).output().context("cannot start git")?;
        if !output.status.success() {
            let reason = String::from_utf8_lossy(&output.stderr);
            bail!("cannot download {url} at {version}\n{}", reason.trim());
        }
    }
    Ok(())
}
