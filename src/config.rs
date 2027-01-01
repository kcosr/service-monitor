//! The only place checks and network destinations can be defined.
use crate::{
    probes::ProbeConfig,
    scheduler::{Job, Limits},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const DAY: Duration = Duration::from_secs(86400);
pub const MAX_CHECKS: usize = 256;
pub const MAX_AGENTS: usize = 8;
pub const MAX_HISTORY: usize = 32768;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    #[serde(skip)]
    pub base: PathBuf,
    pub host: Host,
    pub server: Server,
    scheduler: Schedule,
    retry: Retry,
    history: History,
    pub agents: Vec<Agent>,
    checks: Vec<Check>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Host {
    pub id: String,
    pub label: Option<String>,
    pub filesystems: Vec<PathBuf>,
}

impl Default for Host {
    fn default() -> Self {
        Self {
            id: "local".into(),
            label: None,
            filesystems: vec!["/".into()],
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub listen: SocketAddr,
    pub token_file: Option<PathBuf>,
    pub token_sha256_file: Option<PathBuf>,
    pub allow_anonymous: bool,
    pub public_origin: Option<String>,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            listen: (Ipv4Addr::LOCALHOST, 9137).into(),
            token_file: None,
            token_sha256_file: None,
            allow_anonymous: false,
            public_origin: None,
            tls_cert: None,
            tls_key: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub id: String,
    pub label: Option<String>,
    pub url: String,
    pub token_file: PathBuf,
    pub ca_file: Option<PathBuf>,
    #[serde(default = "agent_timeout", with = "humantime_serde")]
    pub timeout: Duration,
}

fn agent_timeout() -> Duration {
    Duration::from_secs(3)
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Schedule {
    #[serde(with = "humantime_serde")]
    default_interval: Duration,
    #[serde(with = "humantime_serde")]
    default_timeout: Duration,
    #[serde(with = "humantime_serde")]
    startup_jitter: Duration,
    max_concurrency: usize,
    max_concurrency_per_target: usize,
    max_starts_per_second: usize,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            default_interval: Duration::from_secs(60),
            default_timeout: Duration::from_secs(5),
            startup_jitter: Duration::from_secs(30),
            max_concurrency: 8,
            max_concurrency_per_target: 2,
            max_starts_per_second: 4,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Retry {
    attempts: u32,
    #[serde(with = "humantime_serde")]
    initial_delay: Duration,
    #[serde(with = "humantime_serde")]
    jitter: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 1,
            initial_delay: Duration::from_secs(5),
            jitter: Duration::from_secs(2),
        }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct History {
    enabled: bool,
    #[serde(with = "humantime_serde")]
    retention: Duration,
    max_samples: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            enabled: true,
            retention: Duration::from_secs(6 * 3600),
            max_samples: 360,
        }
    }
}

#[derive(Deserialize)]
struct Check {
    id: String,
    name: Option<String>,
    group: Option<String>,
    target: Option<String>,
    #[serde(default, with = "humantime_serde")]
    interval: Option<Duration>,
    #[serde(default, with = "humantime_serde")]
    timeout: Option<Duration>,
    #[serde(default, with = "humantime_serde")]
    startup_jitter: Option<Duration>,
    retries: Option<u32>,
    #[serde(flatten)]
    probe: ProbeConfig,
}

pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128 && !s.contains(char::is_control)
}

fn validate_timing(
    interval: Duration,
    timeout: Duration,
    jitter: Duration,
    retries: u32,
) -> Result<()> {
    ensure!(
        (Duration::from_secs(1)..=DAY).contains(&interval),
        "interval must be 1s to 24h"
    );
    ensure!(
        (Duration::from_millis(100)..=Duration::from_secs(120)).contains(&timeout),
        "timeout must be 100ms to 2m"
    );
    ensure!(jitter <= DAY, "startup_jitter must be at most 24h");
    ensure!(retries <= 5, "at most 5 retries are allowed");
    Ok(())
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let source =
            fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        // Never echo a line from the configuration in diagnostic messages.
        let mut config: Self = toml::from_str(&source).map_err(|err| {
            let line = err.span().map_or(1, |span| {
                1 + source
                    .bytes()
                    .take(span.start)
                    .filter(|b| *b == b'\n')
                    .count()
            });
            anyhow::anyhow!("{} line {line}: {}", path.display(), err.message())
        })?;
        config.base = std::path::absolute(path)?
            .parent()
            .context("missing configuration directory")?
            .to_path_buf();
        Ok(config)
    }

    pub fn prepare(&self) -> Result<(Vec<Job>, Limits)> {
        ensure!(valid_id(&self.host.id), "invalid host.id");
        ensure!(
            self.host.label.as_deref().is_none_or(valid_text),
            "invalid host.label"
        );
        let mut paths = HashSet::new();
        ensure!(
            self.host.filesystems.len() <= 32,
            "at most 32 filesystems are allowed"
        );
        for path in &self.host.filesystems {
            ensure!(
                path.is_absolute()
                    && path
                        .to_str()
                        .is_some_and(|s| s.len() <= 1024 && !s.contains(char::is_control))
                    && paths.insert(path),
                "host.filesystems must contain unique absolute paths"
            );
        }
        ensure!(
            self.agents.len() <= MAX_AGENTS,
            "at most {MAX_AGENTS} remote agents are allowed"
        );
        let mut hosts = HashSet::from([&self.host.id]);
        for agent in &self.agents {
            ensure!(
                valid_id(&agent.id) && hosts.insert(&agent.id),
                "invalid or duplicate agent id"
            );
            ensure!(
                agent.label.as_deref().is_none_or(valid_text),
                "invalid agent label"
            );
            ensure!(
                (Duration::from_millis(100)..=Duration::from_secs(10)).contains(&agent.timeout),
                "agent timeout must be 100ms to 10s"
            );
        }
        let schedule = &self.scheduler;
        let retry = &self.retry;
        validate_timing(
            schedule.default_interval,
            schedule.default_timeout,
            schedule.startup_jitter,
            retry.attempts,
        )
        .context("invalid scheduler or retry defaults")?;
        ensure!(
            (1..=128).contains(&schedule.max_concurrency)
                && (1..=128).contains(&schedule.max_concurrency_per_target),
            "concurrency limits must be 1 to 128"
        );
        ensure!(
            (1..=100).contains(&schedule.max_starts_per_second),
            "max_starts_per_second must be 1 to 100"
        );
        ensure!(
            retry.initial_delay <= Duration::from_secs(60)
                && retry.jitter <= Duration::from_secs(60),
            "retry delays must be at most 60s"
        );
        ensure!(
            self.history.retention <= DAY && self.history.max_samples <= 1440,
            "history limits are 24h and 1440 samples"
        );
        ensure!(
            self.checks.len() <= MAX_CHECKS,
            "at most {MAX_CHECKS} checks are allowed"
        );
        let mut jobs = Vec::with_capacity(self.checks.len());
        let mut ids = HashSet::new();
        for check in &self.checks {
            if !valid_id(&check.id) {
                bail!("invalid check id at position {}", jobs.len() + 1);
            }
            ensure!(ids.insert(&check.id), "duplicate check id {}", check.id);
            jobs.push(
                check
                    .job(&self.base, schedule, retry)
                    .with_context(|| format!("invalid check {}", check.id))?,
            );
        }
        let limits = Limits {
            max_concurrency: schedule.max_concurrency,
            max_concurrency_per_target: schedule.max_concurrency_per_target,
            max_starts_per_second: schedule.max_starts_per_second,
            retry_delay: retry.initial_delay,
            retry_jitter: retry.jitter,
            retention: self.history.retention,
            max_samples: if self.history.enabled {
                self.history
                    .max_samples
                    .min(MAX_HISTORY / jobs.len().max(1))
            } else {
                0
            },
        };
        Ok((jobs, limits))
    }
}

impl Check {
    fn job(&self, base: &Path, schedule: &Schedule, retry: &Retry) -> Result<Job> {
        let interval = self.interval.unwrap_or(schedule.default_interval);
        let timeout = self.timeout.unwrap_or(schedule.default_timeout);
        let startup_jitter = self.startup_jitter.unwrap_or(schedule.startup_jitter);
        let retries = self.retries.unwrap_or(retry.attempts);
        validate_timing(interval, timeout, startup_jitter, retries)?;
        let name = self.name.as_ref().unwrap_or(&self.id).clone();
        let group = self.group.clone().unwrap_or_else(|| "Services".into());
        ensure!(
            valid_text(&name)
                && valid_text(&group)
                && self.target.as_deref().is_none_or(valid_text),
            "name, group and target must be nonempty text of up to 128 bytes"
        );
        let probe = Arc::new(self.probe.prepare(base)?);
        Ok(Job {
            id: self.id.clone(),
            name,
            group,
            kind: probe.kind().into(),
            target: self.target.clone().unwrap_or_else(|| probe.target()),
            interval,
            timeout,
            startup_jitter,
            retries,
            run: Arc::new(move || {
                let probe = Arc::clone(&probe);
                Box::pin(async move { probe.run(timeout).await })
            }),
        })
    }
}
