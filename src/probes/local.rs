use super::low_water;
use crate::model::{Filesystem, Outcome, Status};
use nix::sys::statvfs::statvfs;
use std::{fs, path::PathBuf, sync::Arc};
use std::{io::ErrorKind, os::unix::fs::FileTypeExt, path::Path, time::Duration};
use tokio::{net::UnixStream, sync::Mutex};

/// A kernel filesystem operation can outlive its async timeout, e.g. on a
/// stalled mount. Hold the lock on the blocking thread until the call returns.
#[derive(Debug)]
pub(super) struct PathReader {
    pub(super) path: PathBuf,
    busy: Arc<Mutex<()>>,
}

impl From<PathBuf> for PathReader {
    fn from(path: PathBuf) -> Self {
        Self {
            path,
            busy: Arc::default(),
        }
    }
}

impl PathReader {
    pub(super) async fn inspect<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Path) -> std::io::Result<T> + Send + 'static,
    ) -> Result<T, Outcome> {
        let guard = self.busy.clone().try_lock_owned().map_err(|_| {
            Outcome::new(
                Status::Unknown,
                "Previous filesystem operation still pending",
            )
        })?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            read(&path)
        })
        .await
        .map_err(|_| Outcome::new(Status::Unknown, "Filesystem worker unavailable"))?
        .map_err(|err| path_failure(&err))
    }

    async fn metadata(&self) -> Result<fs::Metadata, Outcome> {
        self.inspect(|path| fs::metadata(path)).await
    }
}

fn path_failure(error: &std::io::Error) -> Outcome {
    match error.kind() {
        ErrorKind::NotFound => Outcome::new(Status::Critical, "Path does not exist"),
        ErrorKind::PermissionDenied => Outcome::new(Status::Unknown, "Path access denied"),
        _ => Outcome::new(Status::Unknown, "Cannot inspect path"),
    }
}

pub(super) async fn unix(path: &PathReader, connect: bool) -> Outcome {
    let metadata = match path.metadata().await {
        Ok(metadata) => metadata,
        Err(error) => return error,
    };
    if !metadata.file_type().is_socket() {
        return Outcome::new(Status::Critical, "Path is not a Unix socket");
    }
    if !connect {
        return Outcome::new(Status::Ok, "Socket file exists");
    }
    match UnixStream::connect(&path.path).await {
        Ok(_) => Outcome::new(Status::Ok, "Unix socket connection established"),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => path_failure(&error),
        Err(_) => Outcome::new(Status::Critical, "Unix socket connection failed"),
    }
}

/// Synchronous statvfs for both host sampling and probe workers.
pub(crate) fn filesystem(path: &Path) -> std::io::Result<Filesystem> {
    let stats = statvfs(path)?;
    let total_bytes = stats
        .blocks()
        .checked_mul(stats.fragment_size())
        .filter(|&b| b > 0)
        .ok_or_else(|| std::io::Error::other("Filesystem capacity unavailable"))?;
    // Exclude blocks reserved for root. Some filesystems encode negative availability
    // as an unsigned overflow when the reserve has already been consumed.
    let available_bytes = if stats.blocks_available() > stats.blocks() {
        0
    } else {
        stats.blocks_available() * stats.fragment_size()
    };
    Ok(Filesystem {
        path: path.display().to_string(),
        total_bytes,
        available_bytes,
        used_percent: 100.0 - available_bytes as f64 / total_bytes as f64 * 100.0,
    })
}

pub(super) async fn disk(path: &PathReader, warn: f64, critical: f64) -> Outcome {
    let stats = match path.inspect(filesystem).await {
        Ok(stats) => stats,
        Err(error) => return error,
    };
    let percent = 100.0 - stats.used_percent;
    let mut result = Outcome::new(
        low_water(percent, warn, critical),
        format!("{percent:.1}% free"),
    );
    result.metrics.insert("free_percent".into(), percent);
    result
        .metrics
        .insert("free_bytes".into(), stats.available_bytes as f64);
    result
}

pub(super) async fn file_age(path: &PathReader, warn: Duration, critical: Duration) -> Outcome {
    let metadata = match path.metadata().await {
        Ok(metadata) => metadata,
        Err(error) => return error,
    };
    if !metadata.is_file() {
        return Outcome::new(Status::Critical, "Expected a regular file");
    }
    let Ok(modified) = metadata.modified() else {
        return Outcome::new(Status::Unknown, "Modification time unavailable");
    };
    let Ok(age) = modified.elapsed() else {
        return Outcome::new(Status::Unknown, "Modification time is in the future");
    };
    let status = if age >= critical {
        Status::Critical
    } else if age >= warn {
        Status::Warning
    } else {
        Status::Ok
    };
    let mut result = Outcome::new(
        status,
        format!(
            "Modified {} ago",
            humantime::format_duration(Duration::from_secs(age.as_secs()))
        ),
    );
    result
        .metrics
        .insert("age_seconds".into(), age.as_secs_f64());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn outstanding_kernel_call_cannot_accumulate_more_readers() {
        let reader = Arc::new(PathReader::from(PathBuf::from("/")));
        let task_reader = reader.clone();
        let (started, running) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let task = tokio::spawn(async move {
            task_reader
                .inspect(move |_| {
                    started.send(()).unwrap();
                    let _ = wait.recv_timeout(Duration::from_secs(5));
                    Ok(())
                })
                .await
        });
        running.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(reader.metadata().await.unwrap_err().status, Status::Unknown);
        release.send(()).unwrap();
        drop(reader.busy.lock().await);
        reader.metadata().await.unwrap();
    }
}
