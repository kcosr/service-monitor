//! Validate an administrator's fixed probe configuration once, then run it repeatedly.
mod git;
mod local;
mod network;
mod process;

pub(crate) use local::filesystem;

use crate::model::{Outcome, Status};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProbeConfig {
    Http(network::HttpConfig),
    Tcp {
        host: String,
        port: u16,
    },
    Tls {
        host: String,
        #[serde(default = "https_port")]
        port: u16,
        resolve: Option<IpAddr>,
        ca_file: Option<PathBuf>,
        #[serde(default = "warn_days")]
        warn_days: u32,
        #[serde(default = "critical_days")]
        critical_days: u32,
    },
    Unix {
        path: PathBuf,
        #[serde(default)]
        connect: bool,
    },
    Disk {
        path: PathBuf,
        #[serde(default = "warn_percent")]
        warn_percent: f64,
        #[serde(default = "critical_percent")]
        critical_percent: f64,
    },
    FileAge {
        path: PathBuf,
        #[serde(with = "humantime_serde")]
        warn_age: Duration,
        #[serde(with = "humantime_serde")]
        critical_age: Duration,
    },
    Git {
        path: PathBuf,
        #[serde(default, with = "humantime_serde")]
        warn_idle: Option<Duration>,
        #[serde(default)]
        scan_clean: bool,
    },
    Systemd {
        unit: String,
        #[serde(default)]
        mode: process::UnitMode,
        #[serde(default)]
        require_enabled: bool,
    },
    Command {
        program: PathBuf,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        show_output: bool,
    },
}

fn https_port() -> u16 {
    443
}
fn warn_days() -> u32 {
    30
}
fn critical_days() -> u32 {
    7
}
fn warn_percent() -> f64 {
    15.0
}
fn critical_percent() -> f64 {
    5.0
}

/// Validated, reusable probe. Never accept executable names or arguments from a check request.
#[derive(Debug)]
pub struct Probe {
    kind: &'static str,
    target: String,
    action: Action,
}

#[derive(Debug)]
enum Action {
    Http(Box<network::Http>),
    Tcp(String, u16),
    Tls(network::Tls),
    Unix(local::PathReader, bool),
    Disk(local::PathReader, f64, f64),
    FileAge(local::PathReader, Duration, Duration),
    Git(git::Repository),
    Systemd(String, process::UnitMode, bool),
    Command(PathBuf, Vec<String>, bool),
}

fn resolve_path(base: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "path cannot be empty");
    ensure!(
        !path.as_os_str().as_encoded_bytes().contains(&0),
        "invalid path"
    );
    Ok(base.join(path))
}

impl ProbeConfig {
    pub fn prepare(&self, base: &Path) -> Result<Probe> {
        let (kind, target, action) = match self {
            Self::Http(config) => {
                let http = config.prepare(base)?;
                ("http", http.target(), Action::Http(Box::new(http)))
            }
            Self::Tcp { host, port } => {
                let target = network::address(host, *port)?;
                ("tcp", target, Action::Tcp(host.clone(), *port))
            }
            Self::Tls {
                host,
                port,
                resolve,
                ca_file,
                warn_days,
                critical_days,
            } => {
                ensure!(
                    critical_days < warn_days,
                    "require critical_days < warn_days"
                );
                let ca = ca_file
                    .as_deref()
                    .map(|p| resolve_path(base, p))
                    .transpose()?;
                let tls = network::Tls::new(
                    host,
                    *port,
                    *resolve,
                    ca.as_deref(),
                    *warn_days,
                    *critical_days,
                )?;
                ("tls", tls.address.clone(), Action::Tls(tls))
            }
            Self::Unix { path, connect } => {
                let path = resolve_path(base, path)?;
                (
                    "unix",
                    path.display().to_string(),
                    Action::Unix(path.into(), *connect),
                )
            }
            Self::Disk {
                path,
                warn_percent,
                critical_percent,
            } => {
                ensure!(
                    0.0 <= *critical_percent
                        && critical_percent < warn_percent
                        && *warn_percent <= 100.0,
                    "require 0 <= critical_percent < warn_percent <= 100"
                );
                let path = resolve_path(base, path)?;
                (
                    "disk",
                    path.display().to_string(),
                    Action::Disk(path.into(), *warn_percent, *critical_percent),
                )
            }
            Self::FileAge {
                path,
                warn_age,
                critical_age,
            } => {
                ensure!(
                    !warn_age.is_zero() && warn_age < critical_age,
                    "require 0 < warn_age < critical_age"
                );
                let path = resolve_path(base, path)?;
                (
                    "file_age",
                    path.display().to_string(),
                    Action::FileAge(path.into(), *warn_age, *critical_age),
                )
            }
            Self::Git {
                path,
                warn_idle,
                scan_clean,
            } => {
                ensure!(
                    warn_idle.is_none_or(|d| d.as_secs() > 0 && d.subsec_nanos() == 0),
                    "warn_idle must be a positive whole number of seconds"
                );
                let path = resolve_path(base, path)?;
                (
                    "git",
                    path.display().to_string(),
                    Action::Git(git::Repository::new(path, *warn_idle, *scan_clean)),
                )
            }
            Self::Systemd {
                unit,
                mode,
                require_enabled,
            } => {
                process::validate_unit(unit, *mode)?;
                (
                    "systemd",
                    unit.clone(),
                    Action::Systemd(unit.clone(), *mode, *require_enabled),
                )
            }
            Self::Command {
                program,
                args,
                show_output,
            } => {
                ensure!(
                    program.is_absolute() && program.file_name().is_some(),
                    "program must be an absolute executable path"
                );
                ensure!(
                    !args.iter().any(|arg| arg.contains('\0')),
                    "invalid command argument"
                );
                let program = resolve_path(base, program)?;
                (
                    "command",
                    program.display().to_string(),
                    Action::Command(program, args.clone(), *show_output),
                )
            }
        };
        Ok(Probe {
            kind,
            target,
            action,
        })
    }
}

impl Probe {
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// Concurrency key. Omit HTTP paths, query strings and command arguments.
    pub fn target(&self) -> String {
        self.target.clone()
    }

    pub async fn run(&self, timeout: Duration) -> Outcome {
        match tokio::time::timeout(timeout, self.execute()).await {
            Ok(result) => result,
            Err(_) => Outcome::new(Status::Critical, "Probe timed out"),
        }
    }

    async fn execute(&self) -> Outcome {
        match &self.action {
            Action::Http(http) => http.run().await,
            Action::Tcp(host, port) => network::tcp(host, *port).await,
            Action::Tls(tls) => tls.run().await,
            Action::Unix(path, connect) => local::unix(path, *connect).await,
            Action::Disk(path, warn, critical) => local::disk(path, *warn, *critical).await,
            Action::FileAge(path, warn, critical) => local::file_age(path, *warn, *critical).await,
            Action::Git(repo) => repo.run().await,
            Action::Command(program, args, show_output) => {
                process::command(program, args, *show_output).await
            }
            Action::Systemd(unit, mode, require_enabled) => {
                process::systemd(unit, *mode, *require_enabled).await
            }
        }
    }
}

/// Common policy for quantities where lower values are worse.
fn low_water(value: f64, warn: f64, critical: f64) -> Status {
    if value <= critical {
        Status::Critical
    } else if value <= warn {
        Status::Warning
    } else {
        Status::Ok
    }
}

#[cfg(test)]
mod tests;
