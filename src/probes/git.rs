//! Read one trusted local worktree. Never fetch, refresh the index or return paths.
use super::{local::PathReader, process};
use crate::model::{GitSnapshot, Outcome, Status};
use chrono::{DateTime, Utc};
use std::{
    ffi::OsStr,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tokio::process::Command;

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 10_000;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub(super) struct Repository {
    root: PathReader,
    warn_idle: Option<Duration>,
    scan_clean: bool,
    previous: Mutex<Option<Observation>>,
}

#[derive(Debug)]
struct Observation {
    signature: u64,
    checked: DateTime<Utc>,
    idle_since: DateTime<Utc>,
}

impl Repository {
    pub(super) fn new(path: PathBuf, warn_idle: Option<Duration>, scan_clean: bool) -> Self {
        Self {
            root: path.into(),
            warn_idle,
            scan_clean,
            previous: Mutex::default(),
        }
    }

    fn command(&self) -> Command {
        let mut cmd = process::local_command(Path::new("/usr/bin/git"));
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .args(["--no-optional-locks", "--no-pager", "-C"])
            .arg(&self.root.path)
            // Pin both paths. Never discover a parent repository by accident.
            .args(["--git-dir=.git", "--work-tree=."])
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args([
                "-c",
                "core.untrackedCache=false",
                "-c",
                "protocol.allow=never",
            ]);
        cmd
    }

    async fn output(&self, args: &[&str]) -> Result<Vec<u8>, Outcome> {
        let mut cmd = self.command();
        cmd.args(args);
        match process::execute(cmd, MAX_BYTES + 1).await {
            Ok((status, bytes)) if status.success() => {
                if bytes.len() as u64 > MAX_BYTES {
                    Err(unknown("Git output exceeds 2 MiB"))
                } else {
                    Ok(bytes)
                }
            }
            _ => Err(unknown("Unable to read local Git worktree")),
        }
    }

    pub(super) async fn run(&self) -> Outcome {
        self.inspect().await.unwrap_or_else(|error| error)
    }

    async fn inspect(&self) -> Result<Outcome, Outcome> {
        // Even 'status' can start repository-defined clean/process filters.
        // Reject those configurations without reading or displaying the commands.
        let mut config = self.command();
        config.args([
            "config",
            "--includes",
            "--name-only",
            "--get-regexp",
            r"^filter\..*\.(clean|process)$",
        ]);
        match process::execute(config, 0).await {
            Ok((status, _)) if status.code() == Some(1) => {}
            Ok((status, _)) if status.success() => {
                return Err(unknown("External Git filters are unsupported"));
            }
            _ => return Err(unknown("Git or worktree configuration unavailable")),
        }

        // A checkout can rely on a globally installed driver (e.g. Git LFS).
        // Without it, even clean files can look modified. Ask Git for tracked
        // paths whose filter attribute is neither unspecified nor explicitly off.
        let filtered = self
            .output(&[
                "ls-files",
                "--cached",
                "-z",
                "--",
                ":(exclude,attr:!filter)",
                ":(exclude,attr:-filter)",
            ])
            .await?;
        if !filtered.is_empty() {
            return Err(unknown("External Git filters are unsupported"));
        }

        let bytes = self
            .output(&[
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--ahead-behind",
                "--renames",
                "--untracked-files=all",
                "--ignore-submodules=all",
            ])
            .await?;
        let mut tree = parse_status(&bytes)?;
        if tree.data.changed == 0 && self.scan_clean {
            let paths = self.output(&["ls-files", "--cached", "-z"]).await?;
            for path in paths
                .split(|byte| *byte == 0)
                .filter(|path| !path.is_empty())
            {
                tree.add_path(path)?;
            }
        }
        let tree = self
            .root
            .inspect(move |root| tree.modification_times(root))
            .await?;
        Ok(self.report(tree, Utc::now()))
    }

    fn report(&self, tree: Tree, now: DateTime<Utc>) -> Outcome {
        let mut data = tree.data;
        data.warn_idle_seconds = self.warn_idle.map(|duration| duration.as_secs());
        let mut previous = self.previous.lock().unwrap();
        if data.changed == 0 {
            *previous = None;
        } else {
            // Use real file times even on the first run. For deletions, restored
            // mtimes and index-only edits, use the first observation of that change.
            let signature = tree.signature.finish();
            let idle_since = match previous.as_ref() {
                Some(old) if old.signature == signature => old.idle_since,
                old => data
                    .last_edit
                    .filter(|time| {
                        !tree.missing && *time <= now && old.is_none_or(|o| *time > o.checked)
                    })
                    .unwrap_or(now),
            };
            data.idle_seconds = Some((now - idle_since).num_seconds().max(0) as u64);
            *previous = Some(Observation {
                signature,
                checked: now,
                idle_since,
            });
        }
        let idle_warning = data
            .idle_seconds
            .zip(data.warn_idle_seconds)
            .is_some_and(|(age, threshold)| age >= threshold);
        let status = if data.conflicts > 0 || idle_warning {
            Status::Warning
        } else {
            Status::Ok
        };
        let mut result = Outcome::new(status, summary(&data));
        result.git = Some(Box::new(data));
        result
    }
}

fn summary(data: &GitSnapshot) -> String {
    let branch = data.branch.as_deref().unwrap_or("Detached HEAD");
    let head = data.head.as_deref().unwrap_or("unborn");
    let mut parts = vec![format!("{branch} ({head})")];
    if let Some(age) = data.idle_seconds {
        parts.push(format!(
            "{} changed, {} staged, {} unstaged, {} untracked",
            data.changed, data.staged, data.unstaged, data.untracked
        ));
        match data.conflicts {
            0 => {}
            1 => parts.push("1 conflict".into()),
            n => parts.push(format!("{n} conflicts")),
        }
        parts.push(format!(
            "idle {}",
            humantime::format_duration(Duration::from_secs(age))
        ));
    } else {
        parts.push("clean".into());
    }
    if let Some(time) = data.last_edit {
        parts.push(format!(
            "last edit {}",
            time.format("%Y-%m-%d %H:%M:%S UTC")
        ));
    }
    parts.push(match (data.ahead, data.behind) {
        (Some(a), Some(b)) => format!("{a} ahead, {b} behind (cached)"),
        _ if data.upstream.is_some() => "upstream comparison unavailable".into(),
        _ => "no upstream".into(),
    });
    parts.join(" · ")
}

fn unknown(message: &'static str) -> Outcome {
    Outcome::new(Status::Unknown, message)
}

fn malformed() -> Outcome {
    unknown("Incomplete or invalid Git status")
}

#[derive(Default)]
struct Tree {
    data: GitSnapshot,
    paths: Vec<PathBuf>,
    signature: DefaultHasher,
    missing: bool,
}

impl Tree {
    fn add_path(&mut self, bytes: &[u8]) -> Result<(), Outcome> {
        if self.paths.len() >= MAX_FILES {
            return Err(unknown("Git file limit exceeded"));
        }
        let path = Path::new(OsStr::from_bytes(bytes));
        if bytes.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(malformed());
        }
        self.paths.push(path.to_owned());
        Ok(())
    }

    fn modification_times(mut self, root: &Path) -> io::Result<Self> {
        for path in &self.paths {
            let meta = match fs::symlink_metadata(root.join(path)) {
                Ok(m) if m.is_file() || m.is_symlink() => m,
                Ok(_) => continue,
                Err(e) => match e.kind() {
                    // Replacing a directory with a file also deletes its children.
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {
                        self.missing = true;
                        continue;
                    }
                    _ => return Err(e),
                },
            };
            let time = meta.modified()?;
            time.hash(&mut self.signature);
            meta.len().hash(&mut self.signature);
            // Detect a replacement even if a tool restores the previous mtime.
            (meta.ino(), meta.ctime(), meta.ctime_nsec()).hash(&mut self.signature);
            self.data.last_edit = self.data.last_edit.max(Some(time.into()));
        }
        Ok(self)
    }
}

// Porcelain v2 with -z uses raw bytes for paths. A rename consumes a second
// NUL-delimited path, and a file with both index and worktree edits counts once.
fn parse_status(bytes: &[u8]) -> Result<Tree, Outcome> {
    let mut records = bytes
        .strip_suffix(&[0])
        .ok_or_else(malformed)?
        .split(|b| *b == 0);
    let mut tree = Tree::default();
    let (mut oid, mut head) = (false, false);
    while let Some(record) = records.next() {
        if let Some(value) = record.strip_prefix(b"# branch.upstream ") {
            tree.data.upstream = Some(process::first_line(value));
            continue;
        }
        if let Some(value) = record.strip_prefix(b"# branch.ab +") {
            let counts = std::str::from_utf8(value).map_err(|_| malformed())?;
            let (a, b) = counts.split_once(" -").ok_or_else(malformed)?;
            tree.data.ahead = Some(a.parse().map_err(|_| malformed())?);
            tree.data.behind = Some(b.parse().map_err(|_| malformed())?);
            continue;
        }
        // A new HEAD, branch name or tracking ref alone is not a file edit.
        if !record.starts_with(b"# ") {
            record.hash(&mut tree.signature);
        }
        if let Some(value) = record.strip_prefix(b"# branch.oid ") {
            oid = true;
            if value != b"(initial)" {
                if !matches!(value.len(), 40 | 64) || !value.iter().all(u8::is_ascii_hexdigit) {
                    return Err(malformed());
                }
                tree.data.head = Some(process::first_line(&value[..7]));
            }
        } else if let Some(value) = record.strip_prefix(b"# branch.head ") {
            head = true;
            if value != b"(detached)" {
                tree.data.branch = Some(process::first_line(value));
            }
        } else if record.starts_with(b"# ") {
            continue;
        } else if let Some(path) = record.strip_prefix(b"? ") {
            tree.data.untracked += 1;
            tree.add_path(path)?;
        } else {
            let fields = match record.first() {
                Some(b'1') => 9,
                Some(b'2') => {
                    records
                        .next()
                        .ok_or_else(malformed)?
                        .hash(&mut tree.signature);
                    10
                }
                Some(b'u') => 11,
                _ => return Err(malformed()),
            };
            let mut parts = record.splitn(fields, |b| *b == b' ');
            parts.next();
            let Some([x, y]) = parts.next() else {
                return Err(malformed());
            };
            if record[0] == b'u' {
                tree.data.conflicts += 1;
            } else {
                tree.data.staged += usize::from(*x != b'.');
                tree.data.unstaged += usize::from(*y != b'.');
            }
            tree.add_path(parts.nth(fields - 3).ok_or_else(malformed)?)?;
        }
    }
    if !oid || !head {
        return Err(malformed());
    }
    // A deletion staged with 'git rm --cached' can also appear as untracked.
    tree.paths.sort_unstable();
    tree.paths.dedup();
    tree.data.changed = tree.paths.len();
    Ok(tree)
}
