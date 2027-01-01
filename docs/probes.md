# Choosing service checks

Give each check a unique `id` and a `type` in a `[[checks]]` table. Add
`name`, `group`, `target`, `interval`, `timeout`, `retries` or `startup_jitter`
to override the [scheduling defaults](scheduling.md). Checks run on the host
that owns their configuration. Relative paths resolve from the configuration
directory, except that a command always needs an absolute executable path.

Use readiness for the main service indicator. Add a separate check when a
failure would require a different response. For example, a successful HTTPS
readiness check and an expiring certificate can coexist. A working timer and
stale output can also coexist.

## HTTP and HTTPS

```toml
[[checks]]
id = "api-ready"
type = "http"
url = "https://api.example.org:8443/ready"
resolve = "127.0.0.1"
ca_file = "certificates/api-ca.pem"
statuses = [200]
assertions = { "/ready" = true, "/store/state" = "online" }
metrics = { queued = "/queue/depth", oldest_seconds = "/queue/age" }

[[checks]]
id = "protected-route"
type = "http"
url = "http://127.0.0.1:8080/private"
statuses = [401]

[[checks]]
id = "build-route"
type = "http"
url = "http://127.0.0.1:8080/v1/builds"
statuses = [405]
assert_headers = { Allow = "POST" }
```

Each attempt makes a fresh GET with redirects and environment proxies disabled.
The default accepted status is 200. Expecting a 401 tests whether a protected
route challenges the caller. It cannot confirm authenticated operations.
`http_status` records the response code, including unexpected codes.

`assert_headers` matches response header names without regard to case. Each
specified header must have exactly one field value matching the configured text.
The build route example verifies the GET response and never creates a build.
It provides no information about worker readiness.

With only status and header checks the probe stops at the headers. Adding JSON assertions or
metrics reads up to 1 MiB of JSON from the same response. Use JSON Pointers,
with `/workers/0/busy` for the first worker, `~1` for a literal slash and
`~0` for a literal tilde. The empty pointer selects the whole value.

- `assertions` maps pointers to expected strings, booleans or numbers. Every
  value and type must match. An integer such as `1` differs from a
  floating-point value such as `1.0`. Failure messages identify the assertion
  by its one-based position in sorted pointer order, keeping values private.
- `metrics` maps up to 31 names to pointers to finite JSON numbers. Names
  may use 1–64 ASCII letters, digits or underscores. `http_status` is reserved.
  Extracted numbers appear on the dashboard. Only select nonsensitive values.

The dashboard formats metric names ending in `_seconds`, `_ms`, `_bytes`
or `_percent` as durations, byte sizes or percentages. For example,
`wait_seconds = "/queue/wait"` displays a value of `0.25` as `0.25s`.
Use a plain name for an unformatted count. The API returns the original
numeric units.

Invalid JSON, missing values, type mismatches and oversized responses are
critical. The monitor never displays the raw body. Keep credentials out of
URLs and check definitions.

## TCP and TLS

```toml
[[checks]]
id = "db-port"
type = "tcp"
host = "db.example.org"
port = 5432

[[checks]]
id = "api-certificate"
type = "tls"
host = "api.example.org"
port = 8443
resolve = "127.0.0.1"
ca_file = "certificates/api-ca.pem"
warn_days = 30
critical_days = 7
```

TCP connects and closes without sending application data. Use a service-specific
client for checks that need a protocol handshake or a database query.

TLS opens a fresh connection and immediately negotiates TLS. The default port
is 443. The probe verifies the certificate chain, validity period and hostname.
It reports the leaf's fractional `tls_days_remaining`. Defaults are warning
at or below 30 days and critical at or below 7. Set the critical threshold
lower than the warning threshold. A failed handshake is critical.

HTTPS and TLS use the operating system's trust store by default. Supplying a
PEM `ca_file` limits trust to the specified bundle, read during configuration
loading. The optional `resolve` IP overrides the connection address while
preserving the original host and port for certificate verification and HTTP
routing. Use a DNS name in the HTTP URL with `resolve`. Network checks share
a concurrency limit by effective destination host and port.

## Systemd services and timers

```toml
[[checks]]
id = "api-service"
type = "systemd"
unit = "api.service"

[[checks]]
id = "report-schedule"
type = "systemd"
unit = "publish-report.timer"
require_enabled = true

[[checks]]
id = "report-result"
type = "systemd"
unit = "publish-report.service"
mode = "oneshot"
```

The monitor calls `/usr/bin/systemctl show` against the system manager for
one named service or timer. `require_enabled` defaults to false. Enable it
when the unit must be persistently enabled at boot. Static units often start
via dependencies or timers.

- `active` is the default mode. Active and reloading units pass. Activating
  or deactivating units warn. Inactive, missing and failed units are critical.
  `uptime_seconds` measures time since systemd recorded entry into active state.
- `oneshot` checks a service's last completed execution. A successful run can
  leave the service inactive. A recorded failure is critical, a run in progress
  warns, and no recorded completion gives unknown. `last_run_age_seconds`
  uses the recorded main-process exit time when available. Systemd can discard
  an inactive unit's execution record. Check the published file separately to
  detect missed runs across reboots.

## Disk space, fresh files and Unix sockets

```toml
[[checks]]
id = "data-space"
type = "disk"
path = "/var/lib"
warn_percent = 15
critical_percent = 5

[[checks]]
id = "report-age"
type = "file_age"
path = "/var/lib/reports/latest.json"
warn_age = "25h"
critical_age = "36h"

[[checks]]
id = "worker-socket"
type = "unix"
path = "/run/worker/service.sock"
connect = false
```

The disk check measures space available to an unprivileged process on the
filesystem containing `path`. It reports `free_percent` and `free_bytes`.
Defaults are warning at or below 15% and critical at or below 5%. Require
`0 <= critical_percent < warn_percent <= 100`. A directory still present
under a lost mount can report the underlying filesystem's capacity.

File age uses the modification time of a regular file and reports `age_seconds`.
Both thresholds are required, with `0 < warn_age < critical_age`. Each
threshold applies at or above the configured age. Missing files are critical
and future timestamps are unknown. Choose an output published only on success.

The Unix probe checks socket file type by default. A stale socket can pass
that check. Set `connect = true` to open and close a Unix stream connection
without sending bytes. Only use it for services that accept empty connections.

## Git checkouts

Monitor one trusted working tree per check. Point `path` at the root that
contains the `.git` directory or file. Run the check as the checkout owner
with read access to the tree and its Git metadata. For a checkout under
`/home`, see the [systemd mount example](operations.md#monitor-a-checkout-under-a-home-directory).

```toml
[[checks]]
id = "project"
name = "Project"
group = "Repositories"
type = "git"
path = "/srv/code/project"
interval = "1h"
timeout = "10s"
retries = 0
warn_idle = "7d"
scan_clean = true
```

To try this on its own, save the example as `project.toml`, adjust `path`
and run `svcmon -c project.toml check --local project`.

The [dashboard row](dashboard.md#inspect-a-git-checkout) shows the branch,
working tree status and counts relative to the **locally cached upstream**.
A fetch by the operator can change those counts.
Recheck reads local state only. Missing tracking data means the comparison is
unavailable. Local commits, a detached HEAD and ordinary edits are informational.
Expand the row for the short commit, staged, unstaged, untracked and conflicted
counts. One path can appear in multiple categories but counts once in the total.

- Conflicts warn immediately. `warn_idle` adds a warning when uncommitted work
  sits idle for the configured duration. Use whole seconds or larger units.
  Omit it to disable idle warnings. A clean tree clears the timer.
- **Latest file edit** is the newest modification time among changed files
  that still exist. With `scan_clean = true`, a clean checkout also reports
  the newest tracked file time. The extra scan is off by default. File times
  can change on checkout or restore and do not identify a commit or author.
- File times can establish age on the first check. When a change has no
  usable timestamp, such as a deletion, the probe times it from observation.
  A newly observed edit resets the timer even if the file count stays fixed.
  This fallback lives in memory and resets on restart. Moving HEAD, changing
  branch names or updating the cached upstream leaves the timer running
  when the pending work is unchanged. Each check evaluates the warning.

The probe uses `/usr/bin/git` with porcelain v2 and optional locks disabled.
It skips submodules and disables fetching, credential prompts, hooks and
the filesystem monitor. It ignores system and global Git configuration,
including ownership exceptions. Repository ignore rules apply. Files hidden
only by a personal global ignore file can appear as untracked.

**Git LFS and other external filters are unsupported.** The check returns
**Unknown** if the repository configures a clean or process driver, or if
a tracked file has an active `filter` attribute. This avoids reporting clean
files as edited when the driver is installed only in global configuration.

Use trusted local filesystems and trusted repository configuration.
The probe bounds Git output at 2 MiB per invocation and file lists at
10,000 entries. Exceeding a bound returns **Unknown**. Keep `scan_clean`
off for large trees. Only summary metadata reaches the API. Filenames,
diffs, repository paths, commit messages and remote URLs stay local.

## Fixed commands

```toml
[[checks]]
id = "report-valid"
type = "command"
program = "/usr/local/libexec/check-report"
args = ["--summary"]
show_output = false
timeout = "5s"
```

Only trusted administrators should be able to edit this configuration, the
executable or its dependencies. Use a read-only check that can safely run
multiple times. It runs as the monitor account with literal arguments, working
directory `/`, `PATH=/usr/bin:/bin`, `LC_ALL=C` and no other inherited
environment. No shell is inserted. Keep secrets out of arguments and avoid
invoking shell interpreters. A timeout or cancellation kills the process
group. Use foreground commands whose children stay in that group.

Exit codes 0, 1, 2 and 3 mean OK, warning, critical and unknown. Other exit
codes, signals and execution errors give unknown. A timeout is critical.
`exit_code` is present for normal exits. Standard input and standard error
go to `/dev/null`. Standard output is discarded by default.
With `show_output = true` the first 4096
bytes are considered and the first line is trimmed, stripped of control
characters and limited to 256 characters. The resulting text is visible to
dashboard and CLI users. Opt in only for deliberately public summaries.

## PostgreSQL

Use [the sample configuration](../examples/postgresql.toml) and
[the fixed query helper](../examples/check-postgres) to distinguish process
health from database readiness. The example contains only the host and
checks. After installing the helper and service file, test the query with
`svcmon -c examples/postgresql.toml check --local app-db`. To run
`config validate` or `serve`, add a [server section](operations.md#configuration)
and configure access first.

Keep the systemd check only on the host running PostgreSQL and set its
actual service unit name. On a client-only host keep the query check and
give the host a distinct ID. A TCP connection only proves the port is
listening. A basic `pg_isready` check tests whether the server accepts
connections. A query verifies that the configured client can authenticate,
connect and see the expected database.

Install the helper as a trusted executable, for example at
`/usr/local/libexec/check-postgres`. It runs `/usr/bin/psql` with a three-second
connect timeout, a two-second statement timeout and read-only transactions.
It compares `SELECT current_database()` to its third argument. The helper
returns a short summary and suppresses client diagnostics. It never needs
a superuser account. Give the monitor a dedicated login with only the
access required for the check.

A libpq service file at `/etc/service-monitor/pg_service.conf` can select the
server, database, TLS trust and an account-owned password file.

```ini
[app]
host=db.example.org
port=5432
dbname=app_prod
user=monitor
sslmode=verify-full
sslrootcert=/etc/service-monitor/db-ca.pem
passfile=/etc/service-monitor/pgpass
```

Restrict the passfile to its owner with mode `0600` and keep it out of Git.
Use a separate service entry and check for each database or client path you
need to verify. Checks against the same PostgreSQL server can share a
`target` to bound concurrency. This query cannot establish that application
tables, migrations or backup contents are correct. For backup monitoring,
check the timer, last execution and age of a receipt written only after a
successful verification.
