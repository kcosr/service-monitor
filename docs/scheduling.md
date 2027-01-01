# Scheduling and check results

Each running `svcmon` process schedules its own local checks. Give each host a
distinct `host.id` so agents with the same check IDs start at different offsets.
Limits apply independently on each host. Two processes probing the same endpoint
can each consume their full budget.

## Choose a cadence

The first three sections show the defaults. The example check overrides its
interval, timeout, startup spread and retry count.

```toml
[scheduler]
default_interval = "60s"
default_timeout = "5s"
startup_jitter = "30s"
max_concurrency = 8
max_concurrency_per_target = 2
max_starts_per_second = 4

[retry]
attempts = 1
initial_delay = "5s"
jitter = "2s"

[history]
enabled = true
retention = "6h"
max_samples = 360

[[checks]]
id = "local-https"
type = "tcp"
host = "127.0.0.1"
port = 443
target = "local-ingress"
interval = "30s"
timeout = "2s"
startup_jitter = "10s"
retries = 2
```

| Setting | Allowed range |
| --- | --- |
| `default_interval`, `interval` | 1 second to 24 hours |
| `default_timeout`, `timeout` | 100 milliseconds to 2 minutes |
| `startup_jitter` | 0 to 24 hours |
| `max_concurrency`, `max_concurrency_per_target` | 1 to 128 |
| `max_starts_per_second` | 1 to 100 |
| `retry.attempts`, `retries` | 0 to 5 additional attempts |
| `retry.initial_delay`, `retry.jitter` | 0 to 60 seconds each |
| `history.retention` | 0 to 24 hours |
| `history.max_samples` | 0 to 1,440 per check, subject to the host limit below |

The first automatic check is due after a stable offset derived from the host
and check IDs. The spread is capped at one interval. Set `startup_jitter = "0s"`
for an immediately due check. The launch limits still apply.

Subsequent deadlines use a monotonic clock and stay on the original cadence.
For a 30-second interval with a 7-second offset, the first three deadlines
are 7, 37 and 67 seconds after start. A slow check, a manual request or a
wall-clock correction leaves those deadlines unchanged. Missed periods
collapse into at most one run. A tick during a queued, executing or retrying
run joins that run. There is never a second pending copy of the check.
One-shot CLI execution only starts requested work.

## Queue and retries

**Check all** and individual requests use the same queue as automatic work.
Each request returns the expected completed `run_count` for each selected
check. Requests for the same pending run get the same count. A caller can
stop waiting when that count has been reached or exceeded on the same host
instance. Restarting the process resets all counters.

An individual request normally goes first, followed by Check all, then
periodic work. Every fourth launch takes the oldest eligible request across
the host. Each target independently gives its oldest eligible check every
fourth launch. A saturated target leaves slots available to other targets.
Give checks that share a constrained backend the same `target` value to
share one concurrency limit, even when the probe addresses differ.

Every attempt uses a slot and counts against the rolling one-second launch
limit. This includes manual checks and retries. A timeout applies to one
attempt. A timeout gives a critical result for any probe type.
Critical and unknown results can retry. `retry.attempts` counts
**additional** attempts, and a check's `retries` overrides it. Zero disables
retries. The initial delay doubles with each retry, with a new offset below
`retry.jitter` added each time. The example waits 5 to under 7 seconds,
then 10 to under 12 seconds, before queueing each retry. Waiting consumes
no concurrency slot. Shutdown cancels queued work and drops running probes.

To size the budget, divide the number of checks by their interval in
seconds. For mixed intervals, add each group's rate. Sixty checks running
once a minute average one start per second, or two if every check retries
once. Reserve capacity for manual checks and slow targets. At four starts
per second even a completely idle scheduler needs at least 14 seconds
to launch 60 simultaneous requests for different checks. A concurrency
limit or retries can make completion take longer.

## Read a snapshot

The current result stays visible until a run finishes. `phase` shows whether
a new attempt is queued, running or waiting to retry. `next_in_ms` reports
the next automatic deadline, independent of the queue. `stale` becomes true
on a running daemon after two intervals plus one timeout without a
completed result. For new checks the clock starts at the first deadline.
In a one-time `check --local` batch, completed results stay current while
the remaining checks finish.

Only the final attempt updates status, duration, metrics, counters and
history. A warning or OK result records `last_success` and clears consecutive
failures. Critical and unknown results record `last_failure`. The initial
unknown state has no failure timestamp. `status_since` records when the
current status was first observed. Display timestamps use UTC.

Samples contain completion time, status and final attempt duration. Each
check keeps at most `max_samples`, further limited to an equal share of
32,768 samples across local checks. Expired samples are discarded on read
and on completion. Set `history.enabled = false`, `retention = "0s"` or
`max_samples = 0` to keep just the current result. All state lives in memory.
