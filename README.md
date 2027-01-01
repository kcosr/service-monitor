# Service Monitor

Service Monitor checks Linux hosts and services from a single Rust executable.
Run `svcmon` once from a terminal, keep it running as a dashboard, or run the
same binary as an agent on up to eight other hosts.

[Quick start](#quick-start) · [Dashboard](docs/dashboard.md) ·
[Checks](docs/probes.md) · [Operations](docs/operations.md) ·
[CLI and API](docs/api.md) · [Android](apps/android/README.md) ·
[Changelog](CHANGELOG.md)

![Service Monitor shows an API returning HTTP 503 and a database certificate nearing expiry alongside host resources and four healthy checks](docs/dashboard.png)

*Two example hosts with simulated results. [Expand the failed check](docs/dashboard.md#investigate-a-failed-check)
to see when it last passed and how long each request took.*

## What you can check

- **Services** — HTTP status, response headers and JSON values, TCP listeners,
  TLS certificate expiry, systemd services and timers, and Unix sockets.
- **Storage and jobs** — free disk space, file age and fixed commands such
  as a [read-only PostgreSQL query](docs/probes.md#postgresql).
- **[Git checkouts](docs/probes.md#git-checkouts)** — changed files, conflicts,
  idle work and commits ahead of or behind the locally cached upstream.
  The check runs `/usr/bin/git` without fetching.
- **Host resources** — CPU, load, memory, uptime and filesystem usage.

The dashboard is built into the executable. It needs no database or Node.js
at runtime. It keeps recent results in memory and clears them on restart.
Use it for live checks and short-term history. Alert delivery, long-term
reporting and service restarts are outside its scope.

## Quick start

On Linux, install a current stable Rust toolchain with Cargo, a C compiler,
Node.js 22.13 or later and npm. The build uses the Cargo and npm lockfiles
and downloads dependencies on first use.

```sh
git clone https://github.com/kcosr/service-monitor.git
cd service-monitor
cargo build --release --locked
./target/release/svcmon -c examples/local.toml check --local root-space
```

This checks the root filesystem once without opening a port. Look for
`root-space` and the percentage of space available. The default thresholds
are **warning** at 15% free and **critical** at 5% free. A nonzero
[exit code](docs/api.md#exit-codes) can describe the result of a successful
probe. Append `--json` for scripts.

### Open the dashboard

[The local example](examples/local.toml) allows anyone on the machine to read
results and request checks. **Use it only on a private machine.** On a shared
host, [configure a token](docs/operations.md#protect-access) before starting.
If your host lacks systemd, remove the two journal checks from a local copy.

```sh
./target/release/svcmon -c examples/local.toml config validate
./target/release/svcmon -c examples/local.toml serve
```

Open [127.0.0.1:9137](http://127.0.0.1:9137/), choose **Check all** and
expand **Root filesystem**. The example also checks the system journal and
its socket. To read results and then request a fresh check from the same
scheduler, run these commands in another terminal from the repository root.

```sh
./target/release/svcmon -c examples/local.toml status
./target/release/svcmon -c examples/local.toml check root-space
```

Stop the dashboard with Ctrl+C. Use `--local` only for a separate one-time
check. It runs under your account and has its own scheduling limits.

## Add an HTTP check

Suppose your application returns `{"ready":true,"queue":{"depth":4}}` at
`/ready`. Append this table to a copy of the configuration and point `url`
at your service. One GET tests readiness and records queue depth.

```toml
[[checks]]
id = "api"
name = "API readiness"
group = "Web"
type = "http"
url = "http://127.0.0.1:8080/ready"
assertions = { "/ready" = true }
metrics = { pending = "/queue/depth" }
interval = "30s"
timeout = "3s"
```

If you saved the copy as `service-monitor.toml` in the repository root,
run `./target/release/svcmon -c service-monitor.toml check --local api`.
Validate the file and start `serve` with the same path to see the new check
on the dashboard.

## Next steps

| Goal | Guide |
| --- | --- |
| Find a failing check and confirm recovery | [Read the dashboard](docs/dashboard.md) |
| Choose checks and tune their frequency | [Probe examples](docs/probes.md) and [scheduling limits](docs/scheduling.md) |
| Monitor a second host | [Try an agent on loopback](docs/operations.md#try-two-processes-on-one-machine), then [connect separate hosts](docs/operations.md#connect-separate-hosts) |
| Keep the monitor running | [Protect access](docs/operations.md#protect-access) and [install the systemd unit](docs/operations.md#run-under-systemd) |
| Check from a phone | [Android client](apps/android/README.md) with optional SOCKS5 routing |
| Automate a recheck | [CLI and HTTP API](docs/api.md) |

[Contributing and testing](CONTRIBUTING.md) · [Release checklist](docs/releasing.md) ·
[MIT license](LICENSE) · [Third-party notices](NOTICE)
