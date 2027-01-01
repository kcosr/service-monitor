//! One owner for all local scheduling decisions. Only running attempts have tasks.
use crate::model::{CheckSnapshot, Outcome, Phase, Sample, Status};
use anyhow::{Result, anyhow};
use chrono::Utc;
use futures_util::FutureExt;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::{Future, pending},
    hash::{DefaultHasher, Hash, Hasher},
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

pub struct Limits {
    pub max_concurrency: usize,
    pub max_concurrency_per_target: usize,
    pub max_starts_per_second: usize,
    pub retry_delay: Duration,
    pub retry_jitter: Duration,
    pub retention: Duration,
    pub max_samples: usize,
}

pub type Runner = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send + Sync>;

pub struct Job {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub group: String,
    pub target: String,
    pub interval: Duration,
    pub timeout: Duration,
    pub startup_jitter: Duration,
    pub retries: u32,
    pub run: Runner,
}

#[derive(Clone)]
pub struct Scheduler {
    tx: mpsc::Sender<Command>,
    stop: CancellationToken,
    stopped: CancellationToken,
}

const MAILBOX: usize = 32;
type Tickets = Vec<(String, u64)>;
enum Command {
    Request(Option<String>, oneshot::Sender<Result<Tickets>>),
    Snapshots(oneshot::Sender<Vec<CheckSnapshot>>),
}

impl Scheduler {
    /// Start with already validated jobs. With automatic disabled only requests launch work.
    pub fn start(host: &str, jobs: Vec<Job>, limits: Limits, automatic: bool) -> Self {
        let mut engine = Engine::new(host, jobs, limits, automatic);
        let (tx, rx) = mpsc::channel(MAILBOX);
        let stop = CancellationToken::new();
        let stopped = CancellationToken::new();
        let signal = stop.clone();
        let finished = stopped.clone().drop_guard();
        tokio::spawn(async move {
            let _finished = finished;
            engine.serve(rx, signal).await;
        });
        Self { tx, stop, stopped }
    }

    /// Return a ticket for the pending or newly admitted logical run of each selection.
    pub async fn request(&self, check: Option<&str>) -> Result<Tickets> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::Request(check.map(str::to_owned), tx))
            .await
            .map_err(|_| anyhow!("Scheduler stopped"))?;
        rx.await.map_err(|_| anyhow!("Scheduler stopped"))?
    }

    pub async fn snapshots(&self) -> Vec<CheckSnapshot> {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Command::Snapshots(tx)).await.is_err() {
            return Vec::new();
        }
        rx.await.unwrap_or_default()
    }

    /// Wait until running attempt futures have been dropped. Idempotent across clones.
    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.stopped.cancelled().await;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Priority {
    Single,
    All,
    Periodic,
}

struct Run {
    priority: Priority,
    order: u64,
    attempts: u32,
    // None while the attempt is executing. Waiting to retry consumes no permit.
    ready: Option<Instant>,
}

struct Slot {
    job: Job,
    target: usize,
    seed: u64,
    next: Option<Instant>,
    pending: Option<Run>,
    current: CheckSnapshot,
    fresh_since: Instant,
    samples: VecDeque<(Instant, Sample)>,
}

fn millis(d: Duration) -> u64 {
    d.as_millis() as u64
}

// DefaultHasher::new is deterministic across processes of the same build.
// Include host and check IDs so neither job order nor machine startup timing matters.
fn hash(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn jitter(seed: u64, spread: Duration) -> Duration {
    // Configured durations are at most one day.
    Duration::from_nanos(seed % (spread.as_nanos() as u64).max(1))
}

impl Slot {
    fn new(host: &str, job: Job, target: usize, automatic: bool, now: Instant) -> Self {
        let seed = hash((host, &job.id));
        let next = automatic.then(|| now + jitter(seed, job.startup_jitter.min(job.interval)));
        let current = CheckSnapshot {
            id: job.id.clone(),
            name: job.name.clone(),
            kind: job.kind.clone(),
            group: job.group.clone(),
            status: Status::Unknown,
            phase: Phase::Idle,
            message: "Waiting for first check".into(),
            stale: false,
            checked_at: None,
            last_success: None,
            last_failure: None,
            status_since: None,
            consecutive_failures: 0,
            run_count: 0,
            duration_ms: None,
            next_in_ms: None,
            interval_ms: millis(job.interval),
            timeout_ms: millis(job.timeout),
            metrics: Default::default(),
            git: None,
            history: Vec::new(),
        };
        Self {
            job,
            target,
            seed,
            next,
            pending: None,
            current,
            fresh_since: next.unwrap_or(now),
            samples: VecDeque::new(),
        }
    }

    fn enqueue(&mut self, priority: Priority, now: Instant, order: &mut u64) {
        if let Some(run) = &mut self.pending {
            run.priority = run.priority.min(priority);
        } else {
            *order += 1;
            self.pending = Some(Run {
                priority,
                order: *order,
                attempts: 0,
                ready: Some(now),
            });
        }
    }

    fn tick(&mut self, now: Instant, order: &mut u64) {
        let Some(due) = self.next.filter(|&due| due <= now) else {
            return;
        };
        // Advance to the first future point of the original grid in constant time.
        let interval = self.job.interval;
        let elapsed = now.duration_since(due).as_nanos();
        let remainder = Duration::from_nanos((elapsed % interval.as_nanos()) as u64);
        self.next = Some(now + (interval - remainder));
        self.enqueue(Priority::Periodic, now, order);
    }

    fn expire(&mut self, now: Instant, limits: &Limits) {
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= limits.retention)
        {
            self.samples.pop_front();
        }
    }

    fn snapshot(&mut self, now: Instant, limits: &Limits) -> CheckSnapshot {
        self.expire(now, limits);
        let mut snapshot = self.current.clone();
        snapshot.phase = match &self.pending {
            None => Phase::Idle,
            Some(run) if run.ready.is_none() => Phase::Running,
            Some(run) if run.attempts > 0 => Phase::Retrying,
            Some(_) => Phase::Queued,
        };
        snapshot.next_in_ms = self
            .next
            .map(|due| millis(due.saturating_duration_since(now)));
        // A one-shot batch has no scheduled refresh to miss. An early result
        // remains the requested result while slower checks finish.
        snapshot.stale = self.next.is_some()
            && now.saturating_duration_since(self.fresh_since)
                >= self.job.interval * 2 + self.job.timeout;
        snapshot.history = self.samples.iter().map(|(_, s)| s.clone()).collect();
        snapshot
    }

    fn finish(
        &mut self,
        outcome: Outcome,
        duration: Duration,
        now: Instant,
        limits: &Limits,
        order: &mut u64,
    ) {
        // A completion can wake the actor after a missed tick. Coalesce it before
        // clearing this run to avoid an immediate second launch.
        self.tick(now, order);
        let run = self
            .pending
            .as_mut()
            .expect("completion without a pending check");
        let failed = matches!(outcome.status, Status::Critical | Status::Unknown);
        if failed && run.attempts <= self.job.retries {
            let delay = limits.retry_delay * (1u32 << (run.attempts - 1));
            let seed = hash((self.seed, self.current.run_count, run.attempts));
            run.ready = Some(now + delay + jitter(seed, limits.retry_jitter));
            *order += 1;
            run.order = *order;
            return;
        }
        self.pending = None;
        self.fresh_since = now;
        let at = Utc::now();
        let current = &mut self.current;
        if current.status_since.is_none() || current.status != outcome.status {
            current.status_since = Some(at);
        }
        if failed {
            current.last_failure = Some(at);
            current.consecutive_failures += 1;
        } else {
            current.last_success = Some(at);
            current.consecutive_failures = 0;
        }
        current.run_count += 1;
        current.checked_at = Some(at);
        current.status = outcome.status;
        current.message = outcome.message;
        current.metrics = outcome.metrics;
        current.git = outcome.git;
        current.duration_ms = Some(millis(duration));
        if !limits.retention.is_zero() && limits.max_samples > 0 {
            self.expire(now, limits);
            if self.samples.len() == limits.max_samples {
                self.samples.pop_front();
            }
            self.samples.push_back((
                now,
                Sample {
                    at,
                    status: outcome.status,
                    duration_ms: millis(duration),
                },
            ));
        }
    }
}

#[derive(Default)]
struct Target {
    active: usize,
    starts: u64,
}

struct Engine {
    jobs: Vec<Slot>,
    limits: Limits,
    targets: Vec<Target>,
    order: u64,
    starts: u64,
    recent: VecDeque<Instant>,
    running: JoinSet<(usize, Outcome, Duration)>,
}

impl Engine {
    fn new(host: &str, jobs: Vec<Job>, limits: Limits, automatic: bool) -> Self {
        assert!(
            limits.max_concurrency > 0
                && limits.max_concurrency_per_target > 0
                && limits.max_starts_per_second > 0
        );
        let now = Instant::now();
        let mut ids = HashSet::new();
        let mut target_ids = HashMap::new();
        let jobs = jobs
            .into_iter()
            .map(|job| {
                assert!(ids.insert(job.id.clone()), "duplicate check ID");
                assert!(!job.interval.is_zero() && !job.timeout.is_zero());
                let next_id = target_ids.len();
                let target = *target_ids.entry(job.target.clone()).or_insert(next_id);
                Slot::new(host, job, target, automatic, now)
            })
            .collect();
        let targets = (0..target_ids.len()).map(|_| Target::default()).collect();
        Self {
            jobs,
            limits,
            targets,
            order: 0,
            starts: 0,
            recent: VecDeque::new(),
            running: JoinSet::new(),
        }
    }

    async fn serve(&mut self, mut rx: mpsc::Receiver<Command>, stop: CancellationToken) {
        let mut messages = Vec::with_capacity(MAILBOX);
        while !stop.is_cancelled() && !rx.is_closed() {
            let wake = self.schedule(Instant::now());
            tokio::select! {
                biased;
                _ = stop.cancelled() => break,
                Some(result) = self.running.join_next(), if !self.running.is_empty() => {
                    let (id, outcome, duration) = result.expect("attempt task aborted unexpectedly");
                    let slot = &mut self.jobs[id];
                    self.targets[slot.target].active -= 1;
                    slot.finish(outcome, duration, Instant::now(), &self.limits, &mut self.order);
                }
                // Admit concurrent requests together before spawning a fast probe.
                // The fixed batch size bounds the time spent between scheduling passes.
                count = rx.recv_many(&mut messages, MAILBOX) => {
                    if count == 0 { break; }
                    for message in messages.drain(..) {
                        self.command(message);
                    }
                }
                _ = async {
                    match wake {
                        Some(at) => sleep_until(at).await,
                        None => pending().await,
                    }
                } => {}
            }
        }
        rx.close();
        self.running.shutdown().await;
    }

    fn command(&mut self, message: Command) {
        match message {
            Command::Snapshots(reply) => {
                if !reply.is_closed() {
                    let now = Instant::now();
                    let _ = reply.send(
                        self.jobs
                            .iter_mut()
                            .map(|slot| slot.snapshot(now, &self.limits))
                            .collect(),
                    );
                }
            }
            Command::Request(check, reply) => {
                let _ = reply.send(self.request(check.as_deref()));
            }
        }
    }

    fn request(&mut self, check: Option<&str>) -> Result<Tickets> {
        let now = Instant::now();
        let priority = if check.is_some() {
            Priority::Single
        } else {
            Priority::All
        };
        let mut tickets = Vec::new();
        for slot in &mut self.jobs {
            if check.is_none_or(|id| slot.job.id == id) {
                slot.enqueue(priority, now, &mut self.order);
                tickets.push((slot.job.id.clone(), slot.current.run_count + 1));
            }
        }
        if check.is_some() && tickets.is_empty() {
            return Err(anyhow!("Unknown check"));
        }
        Ok(tickets)
    }

    /// Pick a target, then a job at that target. Every fourth grant uses FIFO
    /// at each level, including when a busy target is only occasionally free.
    fn candidate(&self, now: Instant) -> Option<usize> {
        let ready = self.jobs.iter().enumerate().filter_map(|(id, slot)| {
            let run = slot.pending.as_ref()?;
            let target = slot.target;
            (run.ready? <= now
                && self.targets[target].active < self.limits.max_concurrency_per_target)
                .then_some((id, target, run.priority, run.order))
        });
        let (first, target, _, _) = ready.clone().min_by_key(|&(_, _, priority, order)| {
            ((self.starts % 4 != 3).then_some(priority), order)
        })?;
        if self.targets[target].starts % 4 == 3 {
            ready
                .filter(|&(_, t, _, _)| t == target)
                .min_by_key(|&(_, _, _, order)| order)
                .map(|(id, _, _, _)| id)
        } else {
            Some(first)
        }
    }

    /// Charge every launch, including manual checks and retries. No tokens accrue
    /// during idle periods. The only sleepers are this loop and actual probes.
    fn schedule(&mut self, now: Instant) -> Option<Instant> {
        let second = Duration::from_secs(1);
        while self
            .recent
            .front()
            .is_some_and(|&at| now.duration_since(at) >= second)
        {
            self.recent.pop_front();
        }
        for slot in &mut self.jobs {
            slot.tick(now, &mut self.order);
        }
        while self.running.len() < self.limits.max_concurrency
            && self.recent.len() < self.limits.max_starts_per_second
        {
            let Some(id) = self.candidate(now) else { break };
            self.launch(id, now);
        }
        let mut wake = self.jobs.iter().filter_map(|j| j.next).min();
        if self.running.len() < self.limits.max_concurrency {
            let rate_ready = if self.recent.len() == self.limits.max_starts_per_second {
                self.recent[0] + second
            } else {
                now
            };
            for slot in &self.jobs {
                if self.targets[slot.target].active >= self.limits.max_concurrency_per_target {
                    continue;
                }
                if let Some(ready) = slot.pending.as_ref().and_then(|run| run.ready) {
                    let at = ready.max(rate_ready);
                    wake = Some(wake.map_or(at, |w| w.min(at)));
                }
            }
        }
        wake
    }

    fn launch(&mut self, id: usize, now: Instant) {
        let slot = &mut self.jobs[id];
        let run = slot.pending.as_mut().unwrap();
        run.attempts += 1;
        run.ready = None;
        let target = &mut self.targets[slot.target];
        target.active += 1;
        target.starts += 1;
        self.starts += 1;
        self.recent.push_back(now);

        let probe = slot.job.run.clone();
        let deadline = slot.job.timeout;
        self.running.spawn(async move {
            let start = Instant::now();
            // Also contain panics while constructing the future. Never put a
            // panic payload, command line or transport error into the snapshot.
            let attempt = AssertUnwindSafe(async move { probe().await }).catch_unwind();
            let outcome = match timeout(deadline, attempt).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Outcome::new(Status::Unknown, "Check failed internally"),
                Err(_) => Outcome::new(Status::Critical, "Check timed out"),
            };
            (id, outcome, start.elapsed())
        });
    }
}

#[cfg(test)]
mod tests;
