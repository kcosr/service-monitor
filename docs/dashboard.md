# Read the dashboard

The header identifies the dashboard server. Host cards show the resources
of each monitored machine. The table puts critical results first, followed
by warnings, unknown results and healthy checks.

## Investigate a failed check

In the [example dashboard](../README.md), the reverse proxy is running and
the API still returns HTTP 503. Select **Critical**, then **API readiness**
to inspect the service response.

![Expanded API readiness check with two recent failures after a successful run and a one-minute schedule](check-details.png)

The last success was at 14:30:12 UTC. The next two runs failed. **Status
since** marks the first failure in that sequence. **Recent results** shows
the final attempt of each run, newest first. The small graph beside the
latency shows up to 36 recent durations, scaled to that check's own peak.

1. Check the host and the result text. Here the monitor received an HTTP
   response, so inspect the readiness endpoint and its dependencies.
2. After correcting the cause, use the circular arrow on the **row** to
   request just this check. The arrow on a **host card** requests every
   check on that host. **Check all** includes all hosts, even with a filter.
3. Wait for the check to finish. While work is queued, running or retrying,
   the previous result can still be visible. Confirm that **Checked** has
   advanced and the latest result is healthy.

Rechecks share the [scheduler](scheduling.md#queue-and-retries) with automatic
runs. Requesting an in-progress check joins that run. A completed request
means the monitor received results, which can still include failures.

## Inspect a Git checkout

Search for `dirty origin/main` and expand **Site checkout**. The example
shows three changed files. The last edit was three days ago, so the check
stays healthy for another four days under a [seven-day idle limit](probes.md#git-checkouts).
Conflicts trigger a warning right away.

![Site checkout with three changed files and four days until an idle warning. The main branch is two commits ahead and one behind origin/main.](git-check.png)

The arrows compare the current branch with the upstream ref stored on
the monitored host. **Recheck** reads those local refs without fetching.
After a fetch on that host, recheck to refresh the comparison. Open
**Schedule and recent results** for timestamps and past runs.

## Narrow the list

Combine a status with a host, a group or search terms. Every word must match
somewhere in the host or check details, including the result text. For example,
`db-01 certificate` finds the warning in the example. **Clear filters** restores
the full list. The summary counts and host cards always describe all checks.
On a narrow screen use **Filters** for the selectors and the logo to return
to the overview.

## Missing and stale data

| What you see | What to check |
| --- | --- |
| **Unknown** | Expand the check. It may be awaiting its first result, stale, or unable to run. Check permissions and the [probe settings](probes.md). |
| **Incomplete** | Look for an unavailable resource sample or a filesystem the monitor cannot read. |
| **Unreachable** | Check the agent process, network, TLS trust, token and matching host ID. The last results can remain visible as context. |
| **Disconnected** | The browser lost contact with the dashboard. It retries automatically. Check the dashboard and your connection before interpreting older results. |

A dash in the CPU field is normal at startup. CPU usage needs two samples.
A visible page normally refreshes every five seconds. The checks themselves
follow their [configured intervals](scheduling.md#choose-a-cadence). Restarting
a daemon clears its own history. Restarting the dashboard also ends browser
sessions. See [browser sign-in](operations.md#browser-sign-in) and
[the Android guide](../apps/android/README.md) for access from another device.
