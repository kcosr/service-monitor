//! Coordinate local work and optional, independent agents. Only the scheduler runs probes.
use crate::{
    client::ApiClient,
    config::{Config, Host, MAX_CHECKS, MAX_HISTORY, valid_id},
    metrics::Sampler,
    model::{Batch, Dashboard, HostSnapshot, Phase, RequestError, Selection, Status, Ticket},
    scheduler::{Job, Limits, Scheduler},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};

pub struct Remote {
    id: String,
    label: Option<String>,
    client: ApiClient,
    generation: AtomicU64,
    cache: Mutex<Option<(u64, Instant, Reading)>>,
}

#[derive(Clone)]
struct Reading {
    started: Instant,
    remote_now: DateTime<Utc>,
    host: HostSnapshot,
}

impl Reading {
    fn finish(mut self) -> HostSnapshot {
        // Include time waiting on the network, in the cache and on slower peers.
        // Compare timestamps from the same host so wall-clock skew cannot hide stale data.
        let delay = self.started.elapsed().as_millis() as u64;
        for check in &mut self.host.checks {
            if let Some(at) = check.checked_at {
                let age = self
                    .remote_now
                    .signed_duration_since(at)
                    .num_milliseconds()
                    .max(0) as u64;
                check.stale |= age.saturating_add(delay)
                    >= check
                        .interval_ms
                        .saturating_mul(2)
                        .saturating_add(check.timeout_ms);
            }
            check.next_in_ms = check.next_in_ms.map(|ms| ms.saturating_sub(delay));
        }
        self.host
    }
}

impl Remote {
    pub fn prepare(config: &Config) -> Result<Vec<Self>> {
        config
            .agents
            .iter()
            .map(|agent| {
                let client = ApiClient::new(
                    &agent.url,
                    Some(&config.base.join(&agent.token_file)),
                    agent
                        .ca_file
                        .as_ref()
                        .map(|p| config.base.join(p))
                        .as_deref(),
                    agent.timeout,
                    Some(&agent.id),
                )
                .with_context(|| format!("invalid agent {}", agent.id))?;
                Ok(Self {
                    id: agent.id.clone(),
                    label: agent.label.clone(),
                    client,
                    generation: AtomicU64::new(0),
                    cache: Mutex::new(None),
                })
            })
            .collect()
    }

    async fn fetch(&self) -> Result<Reading> {
        let started = Instant::now();
        let dashboard = self.client.status(None).await?;
        let [mut host]: [HostSnapshot; 1] = dashboard
            .hosts
            .try_into()
            .ok()
            .context("Expected a single agent")?;
        ensure!(
            host.id == self.id && host.reachable && valid_id(&host.instance),
            "Unexpected or unavailable agent"
        );
        let mut ids = HashSet::new();
        ensure!(
            host.checks.len() <= MAX_CHECKS
                && host.checks.iter().all(|c| valid_id(&c.id)
                    && ids.insert(&c.id)
                    && c.history.len() <= 1440
                    && c.metrics.len() <= 32)
                && host.checks.iter().map(|c| c.history.len()).sum::<usize>() <= MAX_HISTORY,
            "Invalid agent checks"
        );
        if let Some(label) = &self.label {
            host.label = label.clone();
        }
        Ok(Reading {
            started,
            remote_now: dashboard.now,
            host,
        })
    }

    async fn snapshot(&self) -> Reading {
        // Concurrent dashboard readers join the same bounded in-flight fetch.
        let mut cache = self.cache.lock().await;
        let generation = self.generation.load(Ordering::Acquire);
        if let Some((previous, last, value)) = cache.as_ref()
            && *previous == generation
            && last.elapsed() < Duration::from_millis(750)
        {
            return value.clone();
        }
        let value = match self.fetch().await {
            Ok(host) => host,
            Err(err) => {
                let mut last = cache
                    .take()
                    .map(|(_, _, snapshot)| snapshot.host)
                    .unwrap_or_else(|| HostSnapshot {
                        id: self.id.clone(),
                        label: self.label.clone().unwrap_or_else(|| self.id.clone()),
                        instance: String::new(),
                        reachable: false,
                        error: None,
                        sampled_at: None,
                        started_at: None,
                        metrics: None,
                        checks: Vec::new(),
                    });
                last.reachable = false;
                last.error = Some(err.to_string());
                last.metrics = None;
                for check in &mut last.checks {
                    check.status = Status::Unknown;
                    check.phase = Phase::Idle;
                    check.stale = true;
                    check.message = "Agent unavailable".into();
                    check.metrics.clear();
                    check.git = None;
                    check.next_in_ms = None;
                    check.status_since = None;
                }
                Reading {
                    started: Instant::now(),
                    remote_now: Utc::now(),
                    host: last,
                }
            }
        };
        *cache = Some((generation, Instant::now(), value.clone()));
        value
    }

    async fn recheck(&self, check: Option<&str>) -> Result<Vec<Ticket>> {
        let batch = self
            .client
            .request(&Selection {
                host: Some(self.id.clone()),
                check: check.map(str::to_owned),
            })
            .await;
        // An older in-flight status read may still hold the mutex. Its result
        // cannot satisfy the next reader, even if the agent just restarted.
        self.generation.fetch_add(1, Ordering::Release);
        let batch = batch?;
        let mut ids = HashSet::new();
        ensure!(
            batch.errors.is_empty()
                && batch.requests.len() <= MAX_CHECKS
                && (check.is_none() || batch.requests.len() == 1)
                && batch.requests.iter().all(|ticket| ticket.host == self.id
                    && valid_id(&ticket.instance)
                    && ticket.instance == batch.requests[0].instance
                    && ticket.run_count > 0
                    && valid_id(&ticket.check)
                    && ids.insert(&ticket.check)
                    && check.is_none_or(|id| ticket.check == id)),
            "Unexpected agent response"
        );
        Ok(batch.requests)
    }
}

pub struct Monitor {
    id: String,
    label: String,
    instance: String,
    started: DateTime<Utc>,
    metrics: Sampler,
    scheduler: Scheduler,
    check_count: usize,
    remotes: Vec<Remote>,
}

impl Monitor {
    pub fn start(
        host: Host,
        jobs: Vec<Job>,
        limits: Limits,
        remotes: Vec<Remote>,
        automatic: bool,
    ) -> Self {
        let check_count = jobs.len();
        let scheduler = Scheduler::start(&host.id, jobs, limits, automatic);
        Self {
            label: host.label.unwrap_or_else(|| host.id.clone()),
            id: host.id,
            instance: format!("{:032x}", rand::random::<u128>()),
            started: Utc::now(),
            metrics: Sampler::start(host.filesystems),
            scheduler,
            check_count,
            remotes,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    async fn local(&self) -> HostSnapshot {
        let checks = self.scheduler.snapshots().await;
        let (sampled_at, metrics, mut error) = self.metrics.current();
        let reachable = checks.len() == self.check_count;
        if !reachable {
            error = Some("Scheduler unavailable".into());
        }
        HostSnapshot {
            id: self.id.clone(),
            label: self.label.clone(),
            instance: self.instance.clone(),
            reachable,
            error,
            started_at: Some(self.started),
            sampled_at,
            metrics,
            checks,
        }
    }

    pub async fn status(&self, host: Option<&str>) -> Dashboard {
        let selected = self
            .remotes
            .iter()
            .filter(|r| host.is_none_or(|id| id == r.id));
        let readings = join_all(selected.map(Remote::snapshot)).await;
        let mut hosts = Vec::with_capacity(readings.len() + 1);
        if host.is_none_or(|id| id == self.id || id == "@local") {
            hosts.push(self.local().await);
        }
        hosts.extend(readings.into_iter().map(Reading::finish));
        Dashboard {
            version: env!("CARGO_PKG_VERSION").into(),
            now: Utc::now(),
            hosts,
        }
    }

    pub async fn request(&self, selection: &Selection) -> Result<Batch> {
        let host = selection.host.as_deref();
        let check = selection.check.as_deref();
        ensure!(
            host.is_some() || check.is_none(),
            "Specify a host for a single check"
        );
        ensure!(
            host.is_none_or(|id| id == self.id || self.remotes.iter().any(|r| r.id == id)),
            "Unknown host"
        );
        let mut batch = Batch::default();
        if host.is_none_or(|id| id == self.id) {
            let local = self.scheduler.request(check).await?;
            batch
                .requests
                .extend(local.into_iter().map(|(check, run_count)| Ticket {
                    host: self.id.clone(),
                    instance: self.instance.clone(),
                    check,
                    run_count,
                }));
        }
        let selected = self
            .remotes
            .iter()
            .filter(|r| host.is_none_or(|id| id == r.id));
        let responses =
            join_all(selected.map(|r| async move { (&r.id, r.recheck(check).await) })).await;
        for (id, response) in responses {
            match response {
                Ok(tickets) => batch.requests.extend(tickets),
                Err(err) => batch.errors.push(RequestError {
                    host: id.clone(),
                    message: err.to_string(),
                }),
            }
        }
        Ok(batch)
    }

    pub async fn shutdown(&self) {
        self.scheduler.shutdown().await;
    }
}
