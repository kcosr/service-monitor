//! One host sampler, independent of dashboard readers and scheduled probes.
use crate::{model::HostMetrics, probes::filesystem};
use chrono::{DateTime, Utc};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior},
};

const PERIOD: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct Cpu {
    total: u64,
    idle: u64,
}

impl Cpu {
    fn read(stat: &str) -> Option<Self> {
        // Linux reports guest ticks inside user/nice already. Count iowait as idle.
        let mut fields = stat.lines().next()?.split_whitespace();
        if fields.next()? != "cpu" {
            return None;
        }
        let mut ticks = [0u64; 8];
        for value in &mut ticks {
            *value = fields.next()?.parse().ok()?;
        }
        Some(Self {
            total: ticks.iter().sum(),
            idle: ticks[3] + ticks[4],
        })
    }

    fn usage(self, previous: Self) -> Option<f64> {
        let elapsed = self.total.checked_sub(previous.total)?;
        if elapsed == 0 {
            return None;
        }
        let idle = self.idle.checked_sub(previous.idle)?;
        let busy = elapsed.checked_sub(idle)?;
        Some(100.0 * busy as f64 / elapsed as f64)
    }
}

fn memory(input: &str, key: &str) -> Option<u64> {
    let line = input.lines().find_map(|line| line.strip_prefix(key))?;
    line.split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

fn read(paths: &[PathBuf], previous: Option<Cpu>) -> Option<(HostMetrics, Cpu)> {
    let stat = fs::read_to_string("/proc/stat").ok()?;
    let cpu = Cpu::read(&stat)?;
    let mem = fs::read_to_string("/proc/meminfo").ok()?;
    let uptime = fs::read_to_string("/proc/uptime").ok()?;
    let load = fs::read_to_string("/proc/loadavg").ok()?;
    let metrics = HostMetrics {
        uptime_s: uptime.split('.').next()?.parse().ok()?,
        cpu_percent: previous.and_then(|prev| cpu.usage(prev)),
        cores: stat
            .lines()
            .filter(|line| {
                line.strip_prefix("cpu")
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
            })
            .count(),
        load1: load.split_whitespace().next()?.parse().ok()?,
        memory_total_bytes: memory(&mem, "MemTotal:")?,
        memory_available_bytes: memory(&mem, "MemAvailable:")?,
        filesystems: paths
            .iter()
            .filter_map(|path| filesystem(path).ok())
            .collect(),
    };
    Some((metrics, cpu))
}

struct Reading {
    taken: Instant,
    at: DateTime<Utc>,
    metrics: Option<HostMetrics>,
}

pub struct Sampler {
    started: Instant,
    rx: watch::Receiver<Option<Reading>>,
    paths: usize,
}

impl Sampler {
    pub fn start(paths: Vec<PathBuf>) -> Self {
        let (tx, rx) = watch::channel(None);
        let sampler = Self {
            started: Instant::now(),
            rx,
            paths: paths.len(),
        };
        let paths = Arc::new(paths);
        tokio::spawn(async move {
            let mut cpu = None;
            let mut ticker = tokio::time::interval(PERIOD);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    _ = ticker.tick() => {}
                }
                let selected = paths.clone();
                let taken = Instant::now();
                let at = Utc::now();
                let reading = tokio::task::spawn_blocking(move || read(&selected, cpu)).await;
                let (metrics, next) = reading.ok().flatten().unzip();
                cpu = next;
                if tx.send(Some(Reading { taken, at, metrics })).is_err() {
                    break;
                }
            }
        });
        sampler
    }

    pub fn current(&self) -> (Option<DateTime<Utc>>, Option<HostMetrics>, Option<String>) {
        let sample = self.rx.borrow();
        let Some(reading) = sample.as_ref() else {
            let error =
                (self.started.elapsed() > PERIOD * 3).then(|| "Waiting for host metrics".into());
            return (None, None, error);
        };
        if reading.taken.elapsed() > PERIOD * 3 {
            return (
                Some(reading.at),
                None,
                Some("Host metrics are stale".into()),
            );
        }
        let error = match &reading.metrics {
            None => Some("Could not read host metrics".into()),
            Some(metrics) if metrics.filesystems.len() != self.paths => {
                Some("Some configured filesystems are unavailable".into())
            }
            _ => None,
        };
        (Some(reading.at), reading.metrics.clone(), error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_counts_guest_once_and_handles_counter_resets() {
        let a = Cpu::read("cpu 10 10 0 70 10 0 0 0 10 0").unwrap();
        let b = Cpu::read("cpu 20 10 10 90 20 0 0 0 15 0").unwrap();
        assert_eq!(b.usage(a), Some(40.0));
        assert_eq!(a.usage(b), None);
        assert_eq!(a.usage(a), None);
        assert!(Cpu::read("cpu 8 broken").is_none());
    }

    #[test]
    fn memory_uses_available_not_free() {
        assert_eq!(
            memory("MemFree: 4 kB\nMemAvailable: 30 kB", "MemAvailable:"),
            Some(30 * 1024)
        );
    }

    #[tokio::test]
    async fn metrics_report_partial_collection_and_expire() {
        let mut sampler = Sampler::start(vec!["/".into(), "/proc/no-such-filesystem".into()]);
        sampler.rx.changed().await.unwrap();
        let (when, metrics, error) = sampler.current();
        let metrics = metrics.unwrap();
        assert_eq!(metrics.filesystems.len(), 1);
        assert!(metrics.cores > 0 && metrics.memory_total_bytes > 0);
        assert!(when.is_some() && error.is_some());
        tokio::time::pause();
        tokio::time::advance(PERIOD * 4).await;
        assert!(sampler.current().1.is_none());
    }
}
