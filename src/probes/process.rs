use crate::model::{Outcome, Status};
use anyhow::{Result, ensure};
use nix::{
    sys::{
        signal::{Signal, killpg},
        time::TimeValLike,
    },
    time::ClockId,
    unistd::Pid,
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io,
    path::Path,
    process::{ExitStatus, Stdio},
};
use tokio::{io::AsyncReadExt, process::Command};

const CAPTURE_LIMIT: u64 = 4096;

// A timeout may come from the probe itself or the scheduler dropping its future.
// In either case kill the dedicated group before Tokio reaps its leader.
struct KillGroup(Option<Pid>);

impl Drop for KillGroup {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            let _ = killpg(id, Signal::SIGKILL);
        }
    }
}

pub(super) fn local_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/");
    command
}

pub(super) async fn execute(mut command: Command, limit: u64) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(if limit > 0 {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let mut group = KillGroup(child.id().map(|id| Pid::from_raw(id as i32)));
    let mut output = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        // Read to EOF before reaping the leader, so the group ID cannot be reused
        // during cancellation. Drain excess bytes without growing the buffer.
        (&mut pipe).take(limit).read_to_end(&mut output).await?;
        tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
    }
    let status = child.wait().await?;
    group.0 = None;
    Ok((status, output))
}

pub(super) fn first_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(256)
        .collect()
}

pub(super) async fn command(program: &Path, args: &[String], show_output: bool) -> Outcome {
    let mut command = local_command(program);
    command.args(args);
    let Ok((exit, bytes)) = execute(command, if show_output { CAPTURE_LIMIT } else { 0 }).await
    else {
        return Outcome::new(Status::Unknown, "Unable to run command");
    };
    let Some(code) = exit.code() else {
        return Outcome::new(Status::Unknown, "Command terminated by signal");
    };
    let status = match code {
        0 => Status::Ok,
        1 => Status::Warning,
        2 => Status::Critical,
        _ => Status::Unknown,
    };
    let mut message = first_line(&bytes);
    if message.is_empty() {
        message = format!("Command exited with code {code}");
    }
    let mut result = Outcome::new(status, message);
    result.metrics.insert("exit_code".into(), code.into());
    result
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnitMode {
    #[default]
    Active,
    Oneshot,
}

pub(super) fn validate_unit(unit: &str, mode: UnitMode) -> Result<()> {
    ensure!(
        unit.len() <= 255
            && !unit.starts_with(['-', '.'])
            && unit
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@_-.:\\".contains(&b))
            && (unit.ends_with(".service") || unit.ends_with(".timer")),
        "use a single explicit .service or .timer name"
    );
    ensure!(
        mode != UnitMode::Oneshot || unit.ends_with(".service"),
        "oneshot requires a service"
    );
    Ok(())
}

pub(super) async fn systemd(unit: &str, mode: UnitMode, require_enabled: bool) -> Outcome {
    let mut command = local_command(Path::new("/usr/bin/systemctl"));
    command.args([
        "--system", "--no-pager", "--no-ask-password", "show",
        "--property=LoadState,ActiveState,SubState,UnitFileState,Result,ActiveEnterTimestampMonotonic,ExecMainStartTimestampMonotonic,ExecMainExitTimestampMonotonic",
        "--", unit,
    ]);
    match execute(command, CAPTURE_LIMIT).await {
        Ok((exit, bytes))
            if exit.success()
                || bytes
                    .split(|b| *b == b'\n')
                    .any(|line| line == b"LoadState=not-found") =>
        {
            let now = ClockId::CLOCK_MONOTONIC
                .now()
                .ok()
                .map(|t| t.num_microseconds() as u64);
            evaluate(&String::from_utf8_lossy(&bytes), mode, require_enabled, now)
        }
        _ => Outcome::new(Status::Unknown, "Unable to query systemd"),
    }
}

fn evaluate(
    properties: &str,
    mode: UnitMode,
    require_enabled: bool,
    now_us: Option<u64>,
) -> Outcome {
    let fields: HashMap<_, _> = properties
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let get = |key| fields.get(key).copied().unwrap_or_default();
    let timestamp = |key| get(key).parse::<u64>().ok().filter(|&t| t > 0);
    let active = get("ActiveState");
    let sub = get("SubState");
    match get("LoadState") {
        "" => return Outcome::new(Status::Unknown, "No systemd unit state"),
        "loaded" => {}
        state => return Outcome::new(Status::Critical, format!("Unit {state}")),
    }
    if require_enabled && get("UnitFileState") != "enabled" {
        return Outcome::new(Status::Critical, "Unit is not enabled at boot");
    }

    let mut result = match mode {
        UnitMode::Active => {
            let status = match active {
                "active" | "reloading" => Status::Ok,
                "activating" | "deactivating" => Status::Warning,
                "" => return Outcome::new(Status::Unknown, "Missing systemd activity state"),
                _ => Status::Critical,
            };
            Outcome::new(status, format!("{active} ({sub})"))
        }
        UnitMode::Oneshot => {
            let result = get("Result");
            if active == "failed" || !matches!(result, "" | "success") {
                Outcome::new(Status::Critical, format!("Last run failed ({result})"))
            } else if matches!(active, "activating" | "deactivating") || sub == "running" {
                Outcome::new(Status::Warning, "Run in progress")
            } else if result == "success"
                && timestamp("ExecMainStartTimestampMonotonic").is_some()
                && timestamp("ExecMainExitTimestampMonotonic").is_some()
            {
                Outcome::new(Status::Ok, "Last run succeeded")
            } else {
                Outcome::new(Status::Unknown, "No completed run recorded")
            }
        }
    };
    let timing = match mode {
        UnitMode::Active if matches!(active, "active" | "reloading") => {
            Some(("ActiveEnterTimestampMonotonic", "uptime_seconds"))
        }
        UnitMode::Oneshot => Some(("ExecMainExitTimestampMonotonic", "last_run_age_seconds")),
        _ => None,
    };
    if let Some((key, metric)) = timing
        && let Some(timestamp) = timestamp(key)
        && let Some(age) = now_us.and_then(|now| now.checked_sub(timestamp))
    {
        result
            .metrics
            .insert(metric.into(), age as f64 / 1_000_000.0);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_and_service_results_are_distinct() {
        let active = "LoadState=loaded\nActiveState=active\nSubState=waiting\nUnitFileState=enabled\nActiveEnterTimestampMonotonic=500000";
        let status = evaluate(active, UnitMode::Active, true, Some(3_000_000));
        assert_eq!(status.status, Status::Ok);
        assert_eq!(status.metrics["uptime_seconds"], 2.5);
        let inactive = "LoadState=loaded\nActiveState=inactive\nSubState=dead\nResult=success";
        assert_eq!(
            evaluate(inactive, UnitMode::Active, false, None).status,
            Status::Critical
        );
        assert_eq!(
            evaluate(inactive, UnitMode::Oneshot, false, None).status,
            Status::Unknown
        );
        let done = format!(
            "{inactive}\nExecMainStartTimestampMonotonic=10\nExecMainExitTimestampMonotonic=20"
        );
        assert_eq!(
            evaluate(&done, UnitMode::Oneshot, false, None).status,
            Status::Ok
        );
        assert_eq!(
            evaluate(&done, UnitMode::Oneshot, true, None).status,
            Status::Critical
        );
        assert_eq!(
            evaluate(
                &done.replace("success", "exit-code"),
                UnitMode::Oneshot,
                false,
                None
            )
            .status,
            Status::Critical
        );
    }
}
