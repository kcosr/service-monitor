use super::*;
use std::sync::Mutex;
use tokio::time::advance;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn limits() -> Limits {
    Limits {
        max_concurrency: 8,
        max_concurrency_per_target: 4,
        max_starts_per_second: 30,
        retry_delay: ms(500),
        retry_jitter: Duration::ZERO,
        retention: ms(60_000),
        max_samples: 20,
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<(String, Instant)>>>);

impl Log {
    fn job(&self, id: &str, target: &str, cost: u64, statuses: &[Status]) -> Job {
        let name = id.to_owned();
        let outcomes = VecDeque::from(statuses.to_vec());
        let last = outcomes.back().copied().unwrap_or(Status::Ok);
        let statuses = Mutex::new(outcomes);
        let events = self.clone();
        Job {
            id: id.into(),
            name: id.into(),
            kind: "test".into(),
            group: "Services".into(),
            target: target.into(),
            interval: ms(10_000),
            timeout: ms(8_000),
            startup_jitter: Duration::ZERO,
            retries: 0,
            run: Arc::new(move || {
                events
                    .0
                    .lock()
                    .unwrap()
                    .push((name.clone(), Instant::now()));
                let status = statuses.lock().unwrap().pop_front().unwrap_or(last);
                Box::pin(async move {
                    if cost > 0 {
                        tokio::time::sleep(ms(cost)).await;
                    }
                    let mut result = Outcome::new(status, "done");
                    result.metrics.insert("test".into(), cost as f64);
                    result
                })
            }),
        }
    }

    fn names(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(s, _)| s.clone())
            .collect()
    }

    fn times(&self, start: Instant) -> Vec<u64> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, t)| millis(*t - start))
            .collect()
    }
}

async fn step(n: u64) {
    advance(ms(n)).await;
    // Allow ready attempts and the actor to run without advancing the paused clock.
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn startup_spread_is_stable_bounded_and_independent_of_order() {
    let log = Log::default();
    let make = |host, id| {
        let mut job = log.job(id, "t", 0, &[]);
        job.startup_jitter = ms(60_000);
        Slot::new(host, job, 0, true, Instant::now()).next.unwrap()
    };
    let a = make("host-a", "dns");
    let b = make("host-a", "ssh");
    let c = make("host-b", "dns");
    assert_eq!(a, make("host-a", "dns"));
    assert_ne!(a, b);
    assert_ne!(a, c);
    for when in [a, b, c] {
        assert!(when > Instant::now() && when < Instant::now() + ms(10_000));
    }
    let mut short = log.job("short", "t", 0, &[]);
    short.startup_jitter = ms(250);
    let scheduler = Scheduler::start("host", vec![short], limits(), true);
    assert!(scheduler.snapshots().await[0].next_in_ms.unwrap() < 250);
    step(250).await;
    assert_eq!(log.names(), ["short"]);
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monotonic_periods_do_not_drift_or_replay_skipped_slots() {
    let start = Instant::now();
    let log = Log::default();
    let scheduler = Scheduler::start("host", vec![log.job("a", "t", 4_000, &[])], limits(), true);
    step(0).await;
    step(4_000).await;
    assert_eq!(scheduler.snapshots().await[0].next_in_ms, Some(6_000));
    step(6_000).await;
    // The second run is still pending as the clock jumps across several periods.
    step(47_000).await;
    assert_eq!(log.times(start), [0, 10_000]);
    assert_eq!(scheduler.snapshots().await[0].next_in_ms, Some(3_000));
    step(3_000).await;
    step(4_000).await;
    // An idle job also gets at most one launch after missing several ticks.
    step(53_000).await;
    assert_eq!(log.times(start), [0, 10_000, 60_000, 117_000]);
    assert_eq!(scheduler.snapshots().await[0].next_in_ms, Some(3_000));
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn manual_only_coalesces_queued_and_running_tickets_and_limits_both_levels() {
    let log = Log::default();
    let jobs = [("a", "x"), ("b", "x"), ("c", "y"), ("d", "z")]
        .iter()
        .map(|(id, target)| log.job(id, target, 1000, &[]))
        .collect();
    let mut budget = limits();
    budget.max_concurrency = 2;
    budget.max_concurrency_per_target = 1;
    let scheduler = Scheduler::start("host", jobs, budget, false);
    step(300_000).await;
    assert!(log.names().is_empty());
    assert!(scheduler.request(Some("missing")).await.is_err());
    let (one, two) = tokio::join!(scheduler.request(None), scheduler.request(None));
    assert_eq!(one.unwrap(), two.unwrap());
    step(0).await;
    let snapshot = scheduler.snapshots().await;
    assert!(snapshot.iter().all(|s| s.next_in_ms.is_none()));
    assert_eq!(
        snapshot.iter().map(|s| s.phase).collect::<Vec<_>>(),
        [Phase::Running, Phase::Queued, Phase::Running, Phase::Queued]
    );
    for id in ["a", "b"] {
        assert_eq!(
            scheduler.request(Some(id)).await.unwrap(),
            [(id.to_owned(), 1)]
        );
    }
    step(1_000).await;
    step(1_000).await;
    assert!(
        scheduler
            .snapshots()
            .await
            .iter()
            .all(|s| s.run_count == 1 && s.phase == Phase::Idle)
    );
    assert_eq!(log.names().len(), 4);
    assert_eq!(
        scheduler.request(Some("b")).await.unwrap(),
        [("b".to_owned(), 2)]
    );
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn rolling_window_counts_retries_and_manual_starts_without_holding_slots() {
    let start = Instant::now();
    let log = Log::default();
    let mut a = log.job("a", "x", 0, &[Status::Critical, Status::Ok]);
    a.retries = 1;
    let mut budget = limits();
    budget.max_concurrency = 1;
    budget.max_starts_per_second = 2;
    let scheduler = Scheduler::start(
        "host",
        vec![a, log.job("b", "x", 0, &[]), log.job("c", "x", 0, &[])],
        budget,
        false,
    );
    let ticket = scheduler.request(Some("a")).await.unwrap();
    step(0).await;
    assert_eq!(scheduler.snapshots().await[0].phase, Phase::Retrying);
    step(400).await;
    scheduler.request(Some("b")).await.unwrap();
    step(0).await;
    assert_eq!(log.names(), ["a", "b"]);
    step(300).await;
    assert_eq!(ticket, scheduler.request(Some("a")).await.unwrap());
    scheduler.request(Some("c")).await.unwrap();
    step(299).await;
    assert_eq!(log.names(), ["a", "b"]);
    step(1).await;
    assert_eq!(log.names(), ["a", "b", "a"]);
    step(399).await;
    assert_eq!(log.names().len(), 3);
    step(1).await;
    assert_eq!(log.times(start), [0, 400, 1000, 1400]);
    let a = &scheduler.snapshots().await[0];
    assert_eq!(a.status, Status::Ok);
    assert_eq!(a.run_count, 1);
    assert!(a.last_failure.is_none());
    assert_eq!(a.history.len(), 1);
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn failed_runs_back_off_exponentially_until_retry_budget_is_spent() {
    let start = Instant::now();
    let log = Log::default();
    let mut a = log.job("a", "x", 0, &[Status::Unknown, Status::Critical]);
    a.retries = 2;
    let mut budget = limits();
    budget.retry_jitter = ms(100);
    let scheduler = Scheduler::start("host", vec![a], budget, false);
    scheduler.request(None).await.unwrap();
    step(0).await;
    step(499).await;
    assert_eq!(log.times(start), [0]);
    step(101).await;
    assert_eq!(log.times(start), [0, 600]);
    step(999).await;
    assert_eq!(log.times(start), [0, 600]);
    step(101).await;
    step(10_000).await;
    assert_eq!(log.times(start), [0, 600, 1700]);
    let a = &scheduler.snapshots().await[0];
    assert_eq!(
        (a.run_count, a.consecutive_failures, a.status),
        (1, 1, Status::Critical)
    );
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn single_checks_get_priority_but_a_periodic_job_gets_the_fourth_grant() {
    let log = Log::default();
    let jobs = ["first", "old", "a", "b", "c"].map(|id| log.job(id, "x", 100, &[]));
    let mut budget = limits();
    budget.max_concurrency = 1;
    let scheduler = Scheduler::start("host", jobs.into(), budget, true);
    step(0).await;
    for id in ["a", "b", "c"] {
        scheduler.request(Some(id)).await.unwrap();
    }
    for _ in 0..5 {
        step(100).await;
    }
    assert_eq!(log.names(), ["first", "a", "b", "old", "c"]);
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn all_beats_periodic_and_fifo_also_applies_per_target() {
    let log = Log::default();
    let jobs = ["old", "manual", "all"].map(|id| log.job(id, "x", 0, &[]));
    let mut engine = Engine::new("host", jobs.into(), limits(), false);
    let now = Instant::now();
    let mut order = 0;
    engine.jobs[0].enqueue(Priority::Periodic, now, &mut order);
    engine.jobs[2].enqueue(Priority::All, now, &mut order);
    assert_eq!(engine.candidate(now), Some(2));
    engine.jobs[1].enqueue(Priority::Single, now, &mut order);
    assert_eq!(engine.candidate(now), Some(1));
    // A busy target might always be saturated during global FIFO turns.
    engine.targets[0].starts = 3;
    assert_eq!(engine.candidate(now), Some(0));
    engine.targets[0].starts = 4;
    engine.starts = 7;
    assert_eq!(engine.candidate(now), Some(0));
}

#[tokio::test(start_paused = true)]
async fn current_result_and_samples_have_independent_lifetimes() {
    let log = Log::default();
    let statuses = [
        Status::Critical,
        Status::Critical,
        Status::Warning,
        Status::Ok,
    ];
    let mut job = log.job("a", "x", 100, &statuses);
    job.interval = ms(1000);
    job.timeout = ms(500);
    let mut budget = limits();
    budget.max_samples = 2;
    budget.retention = ms(1_000);
    let scheduler = Scheduler::start("host", vec![job], budget, false);
    let initial = &scheduler.snapshots().await[0];
    assert_eq!(initial.status, Status::Unknown);
    assert!(!initial.stale && initial.checked_at.is_none());
    let mut first = None;
    for (i, status) in statuses.into_iter().enumerate() {
        scheduler.request(None).await.unwrap();
        step(0).await;
        step(100).await;
        let s = &scheduler.snapshots().await[0];
        assert_eq!(s.status, status);
        assert_eq!(s.duration_ms, Some(100));
        assert_eq!(s.metrics["test"], 100.0);
        assert_eq!(s.history.len(), 2.min(i + 1));
        assert_eq!(s.history.last().unwrap().status, status);
        assert_eq!(s.run_count, i as u64 + 1);
        if i == 0 {
            first = s.status_since;
        }
        if i <= 1 {
            assert_eq!(s.consecutive_failures, i as u64 + 1);
            assert_eq!(s.status_since, first);
            assert_eq!(s.last_failure, s.checked_at);
            assert!(s.last_success.is_none());
        } else {
            assert_eq!(s.consecutive_failures, 0);
            assert!(s.last_failure.is_some());
            assert_eq!(s.last_success, s.checked_at);
            assert_eq!(s.status_since, s.checked_at);
        }
    }
    step(900).await;
    assert_eq!(scheduler.snapshots().await[0].history.len(), 1);
    step(100).await;
    let final_result = &scheduler.snapshots().await[0];
    assert!(final_result.history.is_empty());
    assert_eq!(final_result.status, Status::Ok);
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn only_automatic_checks_go_stale_while_waiting_for_a_slow_peer() {
    for automatic in [false, true] {
        let log = Log::default();
        let mut fast = log.job("fast", "x", 100, &[]);
        fast.interval = ms(1000);
        fast.timeout = ms(500);
        let slow = log.job("slow", "x", 5000, &[]);
        let mut budget = limits();
        budget.max_concurrency = 1;
        let scheduler = Scheduler::start("host", vec![fast, slow], budget, automatic);
        if !automatic {
            scheduler.request(None).await.unwrap();
        }
        step(0).await;
        step(100).await;
        assert_eq!(log.names(), ["fast", "slow"]);

        // The slow check holds the only slot past the freshness deadline.
        step(2499).await;
        assert!(!scheduler.snapshots().await[0].stale);
        step(1).await;
        let checks = scheduler.snapshots().await;
        assert_eq!(checks[0].status, Status::Ok);
        assert_eq!(checks[0].stale, automatic);
        assert_eq!(checks[1].phase, Phase::Running);

        if !automatic {
            step(2500).await;
            assert!(scheduler.snapshots().await.iter().all(|c| {
                c.run_count == 1 && c.status == Status::Ok && !c.stale && c.next_in_ms.is_none()
            }));
        }
        scheduler.shutdown().await;
    }
}

#[tokio::test(start_paused = true)]
async fn no_samples_when_either_bound_is_zero_and_no_retries_for_warning() {
    for history in [false, true] {
        let log = Log::default();
        let mut job = log.job("a", "x", 0, &[Status::Warning]);
        job.retries = 3;
        let mut budget = limits();
        if history {
            budget.max_samples = 0;
        } else {
            budget.retention = Duration::ZERO;
        }
        let scheduler = Scheduler::start("host", vec![job], budget, true);
        step(0).await;
        step(2_000).await;
        let s = &scheduler.snapshots().await[0];
        assert!(s.history.is_empty());
        assert_eq!(s.run_count, 1);
        assert_eq!(log.names(), ["a"]);
        scheduler.shutdown().await;
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_drops_future_and_shutdown_cancels_remaining_work() {
    let drops = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct Guard(Arc<std::sync::atomic::AtomicUsize>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let log = Log::default();
    let jobs = ["a", "b", "c"].map(|id| {
        let mut job = log.job(id, "x", 0, &[]);
        job.timeout = ms(500);
        let drops = drops.clone();
        job.run = Arc::new(move || {
            let guard = Guard(drops.clone());
            Box::pin(async move {
                let _guard = guard;
                pending().await
            })
        });
        job
    });
    let mut budget = limits();
    budget.max_concurrency = 1;
    let scheduler = Scheduler::start("host", jobs.into(), budget, true);
    step(0).await;
    step(500).await;
    let s = scheduler.snapshots().await;
    assert_eq!(s[0].status, Status::Critical);
    assert_eq!(s[0].duration_ms, Some(500));
    assert_eq!(s[1].phase, Phase::Running);
    assert_eq!(s[2].phase, Phase::Queued);
    assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
    tokio::join!(scheduler.shutdown(), scheduler.shutdown());
    assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(scheduler.request(None).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn internal_error_does_not_disclose_panic_or_break_other_checks() {
    let log = Log::default();
    let mut bad = log.job("a", "x", 0, &[]);
    bad.run = Arc::new(|| panic!("Sensitive detail"));
    let scheduler = Scheduler::start("host", vec![bad, log.job("b", "x", 0, &[])], limits(), true);
    step(0).await;
    let s = scheduler.snapshots().await;
    assert_eq!(s[0].status, Status::Unknown);
    assert!(!s[0].message.contains("Sensitive"));
    assert_eq!(s[1].status, Status::Ok);
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn peers_only_has_no_local_checks_or_tickets() {
    let scheduler = Scheduler::start("host", vec![], limits(), true);
    assert!(scheduler.request(None).await.unwrap().is_empty());
    assert!(scheduler.request(Some("missing")).await.is_err());
    assert!(scheduler.snapshots().await.is_empty());
    scheduler.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn simultaneous_requests_share_even_immediately_ready_checks() {
    let log = Log::default();
    let scheduler = Scheduler::start("host", vec![log.job("a", "x", 0, &[])], limits(), false);
    let tickets = futures_util::future::join_all((0..24).map(|_| scheduler.request(None))).await;
    assert!(
        tickets
            .into_iter()
            .all(|ticket| ticket.unwrap() == [("a".to_string(), 1)])
    );
    step(0).await;
    assert_eq!(log.names(), ["a"]);
    scheduler.shutdown().await;
}
