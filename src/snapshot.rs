use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread::{self, available_parallelism};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::diff::Change;
use crate::spinner;
use crate::style::NOTICE;

const STORE_DIR: &str = ".steprewind";
const IGNORE_FILE: &str = ".steprewindignore";
const LOCK_FILE: &str = "lock";
const KEPT_PREFIX: &str = "kept-";
const MAX_THREADS: usize = 8;
const OWNER_ALL: u32 = 0o700;

#[derive(Clone, PartialEq)]
enum Kind {
    Dir {
        mode: u32,
    },
    File {
        len: u64,
        modified: SystemTime,
        changed: (i64, i64),
        readonly: bool,
    },
    Link {
        target: PathBuf,
        is_dir: bool,
    },
}

impl Kind {
    fn is_dir(&self) -> bool {
        matches!(self, Self::Dir { .. })
    }
}

#[derive(Clone, PartialEq)]
struct Entry {
    kind: Kind,
    blob: Option<PathBuf>,
}

impl Entry {
    fn differs_from(&self, other: &Self) -> bool {
        if self.kind == other.kind {
            return false;
        }
        let (
            Kind::File { len, readonly, .. },
            Kind::File {
                len: other_len,
                readonly: other_readonly,
                ..
            },
        ) = (&self.kind, &other.kind)
        else {
            return true;
        };
        if len != other_len || readonly != other_readonly {
            return true;
        }
        match (&self.blob, &other.blob) {
            (Some(blob), Some(other_blob)) => {
                blob != other_blob && !same_bytes(blob, other_blob).unwrap_or(false)
            }
            _ => true,
        }
    }
}

type Tree = BTreeMap<PathBuf, Entry>;

#[derive(Clone, Default)]
pub struct Snapshot {
    tree: Tree,
}

impl Snapshot {
    pub fn file_count(&self) -> usize {
        self.files().count()
    }

    pub fn size(&self) -> u64 {
        self.files().sum()
    }

    pub fn changes<'a>(&'a self, after: &'a Self) -> Vec<(Change, &'a Path)> {
        let paths: BTreeSet<&PathBuf> = self.tree.keys().chain(after.tree.keys()).collect();
        let mut changes: Vec<(Change, &Path)> = Vec::new();
        for path in paths.into_iter().rev() {
            let (old, new) = (self.tree.get(path), after.tree.get(path));
            if let (Some(old), Some(new)) = (old, new)
                && !old.differs_from(new)
            {
                continue;
            }
            let Some(change) = Change::between(old, new) else {
                continue;
            };
            let is_dir = new.or(old).is_some_and(|entry| entry.kind.is_dir());
            let holds_last = changes
                .last()
                .is_some_and(|(_, last)| last.starts_with(path));
            if !is_dir || !holds_last {
                changes.push((change, path));
            }
        }
        changes.reverse();
        changes
    }

    fn files(&self) -> impl Iterator<Item = u64> {
        self.tree.values().filter_map(|entry| match entry.kind {
            Kind::File { len, .. } => Some(len),
            _ => None,
        })
    }
}

pub struct Workspace {
    root: PathBuf,
    store: Store,
    ignored: Gitignore,
    latest: Tree,
    blob_count: usize,
    unsaved: BTreeSet<PathBuf>,
}

impl Workspace {
    pub fn open(root: &Path) -> Result<Self> {
        let root = std::path::absolute(root)?;
        if !root.is_dir() {
            bail!("workspace not found: {}", root.display());
        }
        let holds_home = std::env::home_dir().is_some_and(|home| home.starts_with(&root));
        if root.parent().is_none() || holds_home {
            bail!(
                "refusing to snapshot {}, run from a project folder or pass --workspace",
                root.display()
            );
        }

        let mut builder = GitignoreBuilder::new(&root);
        let ignore_file = root.join(IGNORE_FILE);
        if ignore_file.is_file()
            && let Some(error) = builder.add(ignore_file)
        {
            return Err(error.into());
        }

        Ok(Self {
            store: Store::create(&root)?,
            ignored: builder.build()?,
            latest: Tree::new(),
            blob_count: 0,
            unsaved: BTreeSet::new(),
            root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn save(&mut self) -> Result<Snapshot> {
        let mut tree = self.scan()?;
        let known = std::mem::take(&mut self.latest);
        let mut changed = Vec::new();
        for (path, entry) in &mut tree {
            if !matches!(entry.kind, Kind::File { .. }) {
                continue;
            }
            match known.get(path) {
                Some(old) if old.kind == entry.kind && old.blob.is_some() => {
                    entry.blob.clone_from(&old.blob);
                }
                _ => changed.push(path.clone()),
            }
        }
        for (path, blob) in self.store_files(changed) {
            if let Some(entry) = tree.get_mut(&path) {
                entry.blob = blob;
            }
        }
        self.latest = tree.clone();
        Ok(Snapshot { tree })
    }

    pub fn mark(&mut self) -> Result<Snapshot> {
        let mut tree = self.scan()?;
        for (path, entry) in &mut tree {
            if let Some(old) = self.latest.get(path)
                && old.kind == entry.kind
            {
                entry.blob.clone_from(&old.blob);
            }
        }
        self.latest = tree.clone();
        Ok(Snapshot { tree })
    }

    pub fn adopt_edits<'a>(
        &mut self,
        snapshots: impl Iterator<Item = &'a mut Snapshot>,
    ) -> Result<Vec<PathBuf>> {
        let current = self.scan()?;
        let edited: Vec<PathBuf> = current
            .iter()
            .filter(|(path, entry)| {
                self.latest
                    .get(*path)
                    .is_none_or(|old| old.kind != entry.kind)
            })
            .map(|(path, _)| path.clone())
            .collect();
        let deleted: Vec<PathBuf> = self
            .latest
            .keys()
            .filter(|path| !current.contains_key(*path))
            .cloned()
            .collect();

        let mut updates = Tree::new();
        for path in &edited {
            for parent in path.ancestors().skip(1) {
                if let Some(entry) = current.get(parent) {
                    updates.insert(parent.to_path_buf(), entry.clone());
                }
            }
            updates.insert(path.clone(), current[path].clone());
        }
        let edited_files = edited
            .iter()
            .filter(|path| matches!(current[*path].kind, Kind::File { .. }))
            .cloned()
            .collect();
        for (path, blob) in self.store_files(edited_files) {
            if let Some(entry) = updates.get_mut(&path) {
                entry.blob = blob;
            }
        }

        let apply = |tree: &mut Tree| {
            for path in &deleted {
                tree.remove(path);
            }
            for (path, entry) in &updates {
                if !entry.kind.is_dir() {
                    tree.retain(|other, _| other == path || !other.starts_with(path));
                }
                tree.insert(path.clone(), entry.clone());
            }
        };
        apply(&mut self.latest);
        for snapshot in snapshots {
            apply(&mut snapshot.tree);
        }

        let mut changes: Vec<PathBuf> = edited
            .into_iter()
            .filter(|path| !updates[path].kind.is_dir())
            .chain(deleted)
            .collect();
        changes.sort();
        Ok(changes)
    }

    pub fn restore(&mut self, snapshot: &Snapshot) -> Result<usize> {
        let current = self.scan()?;
        let target = &snapshot.tree;

        let is_same = |path: &Path| match (current.get(path), target.get(path)) {
            (Some(now), Some(then)) => now.kind == then.kind,
            _ => false,
        };
        let is_unsaved = |path: &Path| {
            target.get(path).is_some_and(|entry| {
                matches!(entry.kind, Kind::File { .. }) && entry.blob.is_none()
            })
        };
        let outdated: Vec<&PathBuf> = current
            .keys()
            .filter(|path| !is_same(path) && !is_unsaved(path))
            .collect();
        let missing: Vec<(&PathBuf, &Entry)> = target
            .iter()
            .filter(|(path, _)| !is_same(path) && !is_unsaved(path))
            .collect();

        for (path, entry) in &missing {
            if let Some(blob) = &entry.blob
                && !blob.is_file()
            {
                bail!(
                    "the saved copy of {} is gone, nothing was changed",
                    path.display()
                );
            }
        }
        let locked: Vec<String> = outdated
            .iter()
            .filter(|path| is_locked(&self.root.join(path)))
            .map(|path| format!("  {}", path.display()))
            .collect();
        if !locked.is_empty() {
            bail!(
                "these are in use by another program, close it and try again (nothing was changed):\n{}",
                locked.join("\n")
            );
        }

        let mut dir_modes: BTreeMap<&PathBuf, u32> = BTreeMap::new();
        if !outdated.is_empty() || !missing.is_empty() {
            for (path, entry) in &current {
                if let Kind::Dir { mode } = entry.kind
                    && is_closed(mode)
                {
                    set_mode(&self.root.join(path), mode | OWNER_ALL)
                        .with_context(|| format!("cannot unlock {}", path.display()))?;
                    dir_modes.insert(path, mode);
                }
            }
        }

        for path in outdated.iter().rev() {
            let replaced_in_place = matches!(
                (
                    &current[*path].kind,
                    target.get(*path).map(|entry| &entry.kind)
                ),
                (Kind::File { .. }, Some(Kind::File { .. }))
                    | (Kind::Dir { .. }, Some(Kind::Dir { .. }))
            );
            if !replaced_in_place {
                self.remove(path, &current[*path].kind)?;
            }
        }
        for (path, entry) in &missing {
            self.create(path, entry)
                .with_context(|| format!("cannot restore {}", path.display()))?;
            if let Kind::Dir { mode } = entry.kind {
                dir_modes.insert(path, mode);
            }
        }
        dir_modes.retain(|path, _| target.contains_key(*path));
        for (path, mode) in dir_modes.into_iter().rev() {
            set_mode(&self.root.join(path), mode)
                .with_context(|| format!("cannot restore {}", path.display()))?;
        }

        let mut restored = current.clone();
        for path in &outdated {
            restored.remove(*path);
        }
        for (path, saved) in &missing {
            if let Ok(Some(kind)) = read_kind(&self.root.join(path)) {
                restored.insert((*path).clone(), Entry { kind, blob: None });
                if let Some(entry) = restored.get_mut(*path)
                    && same_content(&entry.kind, &saved.kind)
                {
                    entry.blob.clone_from(&saved.blob);
                }
            }
        }
        for (path, entry) in &mut restored {
            if entry.blob.is_none()
                && let Some(saved) = target.get(path)
                && saved.kind == entry.kind
            {
                entry.blob.clone_from(&saved.blob);
            }
        }
        self.latest = restored;

        let changed: BTreeSet<&PathBuf> = outdated
            .into_iter()
            .chain(missing.into_iter().map(|(path, _)| path))
            .collect();
        Ok(changed.len())
    }

    pub fn keep(&self, snapshots: &[&Snapshot]) -> Result<PathBuf> {
        let kept = self.store.create_kept_dir()?;
        let width = snapshots.len().to_string().len();
        let mut last = 0;
        for steps in snapshots.chunk_by(|left, right| left.tree == right.tree) {
            let snapshot = steps[0];
            let first = last + 1;
            last += steps.len();
            let name = if first == last {
                format!("step-{first:0width$}")
            } else {
                format!("steps-{first:0width$}-to-{last:0width$}")
            };
            let step_dir = kept.join(name);
            fs::create_dir(&step_dir)?;

            let mut files = Vec::new();
            for (path, entry) in &snapshot.tree {
                let kept_path = step_dir.join(path);
                match (&entry.kind, &entry.blob) {
                    (Kind::Dir { .. }, _) => fs::create_dir_all(&kept_path)?,
                    (Kind::File { .. }, Some(blob)) => files.push((blob, kept_path)),
                    (Kind::File { .. }, None) => {}
                    (Kind::Link { target, is_dir }, _) => {
                        if let Err(error) = create_link(target, &kept_path, *is_dir) {
                            spinner::print_above(format_args!(
                                "{NOTICE}warning:{NOTICE:#} cannot keep link {}: {error}",
                                path.display()
                            ));
                        }
                    }
                }
            }
            for result in parallel_map(&files, |(blob, kept_path)| {
                fs::hard_link(blob, kept_path).or_else(|_| copy_file(blob, kept_path))
            }) {
                result.with_context(|| format!("cannot write to {}", step_dir.display()))?;
            }
        }
        Ok(kept)
    }

    fn scan(&self) -> Result<Tree> {
        let mut tree = Tree::new();
        let mut dirs = vec![PathBuf::new()];
        while !dirs.is_empty() {
            let mut paths = Vec::new();
            for listing in parallel_map(&dirs, |dir| self.list(dir)) {
                paths.extend(listing?);
            }
            dirs.clear();
            let kinds = parallel_map(&paths, |path| read_kind(&self.root.join(path)));
            for (path, kind) in paths.into_iter().zip(kinds) {
                let kind = match kind {
                    Ok(Some(kind)) => kind,
                    Ok(None) => continue,
                    Err(error) if error.kind() == ErrorKind::NotFound => continue,
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("cannot read {}", path.display()));
                    }
                };
                if kind.is_dir() {
                    dirs.push(path.clone());
                }
                tree.insert(path, Entry { kind, blob: None });
            }
        }
        Ok(tree)
    }

    fn list(&self, dir: &Path) -> Result<Vec<PathBuf>> {
        let full_path = self.root.join(dir);
        let entries = match fs::read_dir(&full_path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound && dir != Path::new("") => {
                return Ok(Vec::new());
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "cannot read {}, add it to {IGNORE_FILE} to skip it",
                        full_path.display()
                    )
                });
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry?;
            let path = dir.join(entry.file_name());
            let is_dir = entry.file_type()?.is_dir();
            if path != Path::new(STORE_DIR) && !self.ignored.matched(&path, is_dir).is_ignore() {
                paths.push(path);
            }
        }
        Ok(paths)
    }

    fn store_files(&mut self, paths: Vec<PathBuf>) -> Vec<(PathBuf, Option<PathBuf>)> {
        let first = self.blob_count;
        self.blob_count += paths.len();
        let jobs: Vec<(PathBuf, PathBuf)> = paths
            .into_iter()
            .enumerate()
            .map(|(index, path)| (path, self.store.path.join((first + index).to_string())))
            .collect();
        let results = parallel_map(&jobs, |(path, blob)| copy_file(&self.root.join(path), blob));

        jobs.into_iter()
            .zip(results)
            .map(|((path, blob), result)| match result {
                Ok(()) => (path, Some(blob)),
                Err(error) => {
                    if self.unsaved.insert(path.clone()) {
                        spinner::print_above(format_args!(
                            "{NOTICE}warning:{NOTICE:#} cannot save {}, it will not be rewound: {error}",
                            path.display()
                        ));
                    }
                    (path, None)
                }
            })
            .collect()
    }

    fn remove(&self, path: &Path, kind: &Kind) -> Result<()> {
        let full_path = self.root.join(path);
        let result = match kind {
            Kind::Dir { .. } => {
                match make_writable(&full_path).and_then(|()| fs::remove_dir(&full_path)) {
                    Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => Ok(()),
                    result => result,
                }
            }
            Kind::Link { is_dir: true, .. } if cfg!(windows) => fs::remove_dir(&full_path),
            Kind::Link { .. } => fs::remove_file(&full_path),
            Kind::File { .. } => {
                make_writable(&full_path).and_then(|()| fs::remove_file(&full_path))
            }
        };
        result.with_context(|| format!("cannot remove {}", path.display()))
    }

    fn create(&self, path: &Path, entry: &Entry) -> Result<()> {
        let full_path = self.root.join(path);
        match (&entry.kind, &entry.blob) {
            (Kind::Dir { .. }, _) => fs::create_dir_all(&full_path)?,
            (Kind::File { .. }, Some(blob)) => {
                let staged = self.store.path.join("staged");
                copy_file(blob, &staged)?;
                if full_path.exists() {
                    make_writable(&full_path)?;
                }
                fs::rename(&staged, &full_path)?;
            }
            (Kind::File { .. }, None) => {}
            (Kind::Link { target, is_dir }, _) => {
                if let Err(error) = create_link(target, &full_path, *is_dir) {
                    spinner::print_above(format_args!(
                        "{NOTICE}warning:{NOTICE:#} cannot restore link {}: {error}",
                        path.display()
                    ));
                }
            }
        }
        Ok(())
    }
}

struct Store {
    base: PathBuf,
    path: PathBuf,
    lock: Option<File>,
}

impl Store {
    fn create(root: &Path) -> Result<Self> {
        let base = root.join(STORE_DIR);
        fs::create_dir_all(&base).with_context(|| format!("cannot create {}", base.display()))?;
        fs::write(base.join(".gitignore"), "*\n")?;
        remove_stale(&base)?;

        let started = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let path = base.join(format!("{started}-{}", std::process::id()));
        fs::create_dir(&path)?;
        let lock = File::create(path.join(LOCK_FILE))?;
        lock.lock()?;
        Ok(Self {
            base,
            path,
            lock: Some(lock),
        })
    }

    fn create_kept_dir(&self) -> Result<PathBuf> {
        let mut number = 1;
        loop {
            let path = self.base.join(format!("{KEPT_PREFIX}{number}"));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => number += 1,
                Err(error) => {
                    return Err(error).with_context(|| format!("cannot create {}", path.display()));
                }
            }
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.lock.take();
        if let Err(error) = fs::remove_dir_all(&self.path) {
            spinner::print_above(format_args!(
                "{NOTICE}warning:{NOTICE:#} cannot remove {}: {error}",
                self.path.display()
            ));
            return;
        }
        remove_empty_store(&self.base);
    }
}

pub struct Cleanup {
    pub removed: usize,
    pub in_use: usize,
}

pub fn gc(root: &Path) -> Result<Cleanup> {
    let root = std::path::absolute(root)?;
    if !root.is_dir() {
        bail!("workspace not found: {}", root.display());
    }
    let base = root.join(STORE_DIR);
    if !base.is_dir() {
        return Ok(Cleanup {
            removed: 0,
            in_use: 0,
        });
    }

    let mut cleanup = remove_stale(&base)?;
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let is_kept = entry.file_name().to_string_lossy().starts_with(KEPT_PREFIX);
        if is_kept && entry.file_type()?.is_dir() {
            remove_run(&entry.path())?;
            cleanup.removed += 1;
        }
    }
    remove_empty_store(&base);
    Ok(cleanup)
}

fn remove_empty_store(base: &Path) {
    let is_last = fs::read_dir(base).is_ok_and(|entries| entries.count() == 1);
    if is_last && fs::remove_file(base.join(".gitignore")).is_ok() {
        let _ = fs::remove_dir(base);
    }
}

fn remove_run(path: &Path) -> Result<()> {
    fs::remove_dir_all(path).with_context(|| format!("cannot remove {}", path.display()))
}

fn remove_stale(base: &Path) -> Result<Cleanup> {
    let mut cleanup = Cleanup {
        removed: 0,
        in_use: 0,
    };
    for entry in fs::read_dir(base)? {
        let path = entry?.path();
        let Ok(lock) = File::open(path.join(LOCK_FILE)) else {
            continue;
        };
        if lock.try_lock().is_ok() {
            drop(lock);
            remove_run(&path)?;
            cleanup.removed += 1;
        } else {
            cleanup.in_use += 1;
        }
    }
    Ok(cleanup)
}

fn read_kind(path: &Path) -> std::io::Result<Option<Kind>> {
    let metadata = fs::symlink_metadata(path)?;
    let kind = if metadata.is_symlink() {
        Kind::Link {
            target: fs::read_link(path)?,
            is_dir: is_dir_link(&metadata),
        }
    } else if metadata.is_dir() {
        Kind::Dir {
            mode: mode(&metadata),
        }
    } else if metadata.is_file() {
        Kind::File {
            len: metadata.len(),
            modified: metadata.modified()?,
            changed: change_marker(&metadata),
            readonly: metadata.permissions().readonly(),
        }
    } else {
        return Ok(None);
    };
    Ok(Some(kind))
}

fn same_bytes(left: &Path, right: &Path) -> std::io::Result<bool> {
    let mut left = BufReader::new(File::open(left)?);
    let mut right = BufReader::new(File::open(right)?);
    loop {
        let (a, b) = (left.fill_buf()?, right.fill_buf()?);
        let len = a.len().min(b.len());
        if len == 0 {
            return Ok(a.is_empty() && b.is_empty());
        }
        if a[..len] != b[..len] {
            return Ok(false);
        }
        left.consume(len);
        right.consume(len);
    }
}

fn same_content(left: &Kind, right: &Kind) -> bool {
    match (left, right) {
        (
            Kind::File { len, modified, .. },
            Kind::File {
                len: other_len,
                modified: other_modified,
                ..
            },
        ) => len == other_len && modified == other_modified,
        _ => false,
    }
}

fn parallel_map<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = available_parallelism().map_or(1, |count| count.get().min(MAX_THREADS));
    let chunk_size = items.len().div_ceil(threads).max(1);
    if items.len() <= threads {
        return items.iter().map(work).collect();
    }
    thread::scope(|scope| {
        let work = &work;
        let workers: Vec<_> = items
            .chunks(chunk_size)
            .map(|chunk| scope.spawn(move || chunk.iter().map(work).collect::<Vec<R>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("worker thread panicked"))
            .collect()
    })
}

#[cfg(windows)]
fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::copy(from, to).map(|_| ())
}

#[cfg(not(windows))]
fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let modified = fs::metadata(from)?.modified()?;
    fs::copy(from, to)?;
    File::open(to)?.set_times(fs::FileTimes::new().set_modified(modified))
}

#[cfg(windows)]
fn make_writable(path: &Path) -> std::io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn make_writable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn is_locked(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;

    const DELETE: u32 = 0x0001_0000;
    const SHARE_ALL: u32 = 0x7;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    File::options()
        .access_mode(DELETE)
        .share_mode(SHARE_ALL)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path)
        .is_err_and(|error| error.kind() != ErrorKind::NotFound)
}

#[cfg(not(windows))]
fn is_locked(_path: &Path) -> bool {
    false
}

#[cfg(windows)]
fn change_marker(metadata: &Metadata) -> (i64, i64) {
    use std::os::windows::fs::MetadataExt;
    (metadata.creation_time() as i64, 0)
}

#[cfg(unix)]
fn change_marker(metadata: &Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.ctime(), metadata.ctime_nsec())
}

#[cfg(windows)]
fn mode(_metadata: &Metadata) -> u32 {
    OWNER_ALL
}

#[cfg(unix)]
fn mode(metadata: &Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o7777
}

fn is_closed(mode: u32) -> bool {
    mode & OWNER_ALL != OWNER_ALL
}

#[cfg(windows)]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(windows)]
fn is_dir_link(metadata: &Metadata) -> bool {
    use std::os::windows::fs::FileTypeExt;
    metadata.file_type().is_symlink_dir()
}

#[cfg(unix)]
fn is_dir_link(_metadata: &Metadata) -> bool {
    false
}

#[cfg(windows)]
fn create_link(target: &Path, path: &Path, is_dir: bool) -> std::io::Result<()> {
    if is_dir {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    }
}

#[cfg(unix)]
fn create_link(target: &Path, path: &Path, _is_dir: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}
