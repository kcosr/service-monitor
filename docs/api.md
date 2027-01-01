# CLI and HTTP API

## Choose an instance

Pass `-c path/to/monitor.toml` or set `SVCMON_CONFIG`. The CLI otherwise
checks `./service-monitor.toml` and then `/etc/service-monitor/service-monitor.toml`.
Use explicit paths in service units. The daemon, validation and one-shot
checks require a file. Without one, client commands use `http://127.0.0.1:9137`.

```sh
svcmon config validate
svcmon config validate --agent
svcmon serve
svcmon agent
```

The two daemon commands are alternatives. A dashboard can monitor local
services and contact configured agents. An agent only exposes local data
and local rechecks.

```sh
svcmon status --json
svcmon status --host edge
svcmon check storage
svcmon check --host edge storage --wait 30s
svcmon check --host edge --all
svcmon check --all
svcmon -c examples/local.toml check --local root-space
svcmon status --url https://monitor.example.org:9137 --ca-file ca.pem --token-file operator.token
```

Use `--wait` with a positive duration of at most 24 hours.
A check ID without a host selects the server's own host. `--all` includes
agents unless scoped by `--host` or `--local`. Use `--url` for a wildcard
listener, a hostname matching a certificate or a tunnel. It overrides the
configured address and **does not inherit the configured token**. Supply
`--token-file` explicitly. The optional `--ca-file` selects a private trust
bundle in place of system roots.

The default wait for a recheck is two minutes. A timeout leaves work in
the running daemon alone. A one-shot process cancels outstanding local
work on exit. When a partial snapshot is available the CLI reports finished
checks and marks pending results unknown. If no response arrived, it prints
a diagnostic on stderr. Use `--json` to get the selected dashboard data
instead of the human-readable report.

## Exit codes

| Exit | Meaning for status and check commands |
| --- | --- |
| 0 | All selected results are healthy |
| 1 | At least one warning |
| 2 | At least one critical result |
| 3 | Unknown, missing, stale or unreachable results, or an operational error |

Critical results take precedence over unknowns, then warnings. `status`
also accounts for incomplete host telemetry. `check` evaluates the requested
checks independently of unrelated telemetry. For command-line syntax errors
the argument parser prints usage and exits with 2.

## Dashboard access

Set `server.token_file` or a [server-only verifier](operations.md#keep-the-client-token-off-the-server)
in `server.token_sha256_file`. The CLI needs the actual token even when the
server uses a verifier. An alternative for local use is to explicitly allow
anonymous access on a loopback listener. For a local development dashboard
accessible to everyone on the same machine, use the following settings.

```toml
[server]
listen = "127.0.0.1:9137"
allow_anonymous = true
```

Anonymous access cannot be combined with a token, browser sessions, agent
mode or a network listener. Agents always require a token. Listening beyond
loopback also requires `server.tls_cert` and `server.tls_key`. A one-shot
`check --local` starts no listener and needs no dashboard credentials.

To enable browser sign-in on a dashboard behind a local HTTPS reverse proxy,
configure the browser-facing origin and a private token file.

```toml
[server]
listen = "127.0.0.1:9137"
token_file = "operator.token"
public_origin = "https://monitor.example.org"
```

Set `public_origin` to the exact HTTPS origin the browser sends. Use a lowercase
hostname, include any non-default port and omit port 443, paths and the trailing
slash. The proxy must preserve the browser's Host and Origin headers, route
only the configured hostname and serve HTTPS. The dashboard ignores forwarded
headers. Use a dedicated hostname because browser cookies are shared across
ports. An authenticated dashboard without `public_origin` accepts bearer
authentication only. The CLI continues to use bearer authentication in both modes.

## HTTP interface

| Method | Path | Behavior |
| --- | --- | --- |
| GET | `/healthz` | Public monitor liveness only, with `{"status":"ok"}` |
| GET | `/api/v1/identity` | Public dashboard hostname and session availability |
| POST | `/api/v1/session` | Exchange a dashboard bearer token for a browser cookie, returning HTTP 204 |
| DELETE | `/api/v1/session` | Revoke the browser session and expire its cookie, returning HTTP 204 |
| GET | `/api/v1/status` | Dashboard snapshot, local host first, agents in configuration order |
| GET | `/api/v1/status/{host}` | Snapshot for just one host. Use `@local` for the server's host |
| POST | `/api/v1/checks` | Queue or join known checks, returning HTTP 202 |

Use `Authorization: Bearer <token>` for protected API requests or send the
dashboard session cookie when available. Explicit authorization takes
precedence. The dashboard HTML, JavaScript and CSS contain no status or token
and are available to render sign-in. Agents expose neither the browser routes
nor web assets. There is no cross-origin API access. POST requires
`Content-Type: application/json`. POST and DELETE require
`X-Svcmon-Request: 1`. The request body limit is 1 KiB.

### Browser sessions

Identity returns only `{"hostname":"edge","sessions":true}`. The hostname is
the configured host ID. When the ID is `local`, the dashboard uses the system
hostname if available. Session availability is true only for the configured
public Host, including any non-default port. It does not indicate whether
the browser has signed in.

- The web app signs in with a bearer token and `{"remember":true}`. The
  persistent cookie and server session expire 400 days after sign-in.
  API clients can request `{"remember":false}` for a browser session cookie
  valid for up to 12 hours. A successful sign-in replaces any presented session.
- The dashboard sets an opaque `__Host-svcmon` cookie with `Secure`,
  `HttpOnly`, `SameSite=Strict` and `Path=/`. All session operations and
  cookie-authenticated rechecks require the exact configured HTTPS Origin
  and Host. Cookie reads also require the matching Host.
- Sign out with DELETE on the session route. The server clears the cookie
  even if the session has expired. Sign-in and sign-out routes are available
  only on dashboards with sessions enabled.
- The dashboard stores up to 256 session digests in memory. Activity never
  extends expiry. New sessions evict expired entries first and then the
  oldest session at capacity. Restarting the dashboard invalidates all
  sessions. A protected request with missing or expired credentials returns
  HTTP 401.

### Request checks

| Request body | Selection |
| --- | --- |
| `{}` | All checks across all hosts |
| `{"host":"edge"}` | All edge checks |
| `{"host":"edge","check":"storage"}` | One check on edge |

Use both IDs when selecting one check through HTTP. For example, with
the anonymous [local example](../examples/local.toml) running on a private
machine, submit a request, then read the current snapshot.

```sh
base=http://127.0.0.1:9137/api/v1
curl --noproxy '*' --fail -sS -H 'X-Svcmon-Request: 1' \
  -H 'Content-Type: application/json' \
  --data '{"host":"local","check":"root-space"}' "$base/checks"
curl --noproxy '*' --fail -sS "$base/status/local"
```

The first response contains tickets. The second can arrive before a check
finishes. Poll status until the counters reach the requested values or your
deadline expires. Use the CLI's `check` command to handle the wait for you.

Arrays, duplicate keys, unknown keys and explicit nulls are rejected.
No request can supply a URL, command, path, environment or arguments.
Malformed requests return a client error. A valid fan-out request can
partially succeed. Examine both arrays in the response even after HTTP 202.
For example, requesting `storage` on `edge` might return the following ticket.

```json
{
  "requests": [
    { "host": "edge", "instance": "c3653e18b59e4f5483ef4f0e684135ac", "check": "storage", "run_count": 9 }
  ],
  "errors": []
}
```

A ticket is complete when the same host and instance reports a matching
check with `run_count` at least the returned count. A new instance means the
daemon restarted. An unavailable host or a missing check cannot confirm the
ticket. Entries in `errors` contain `host` and `message`. A timeout sending
a POST can leave the outcome of submission uncertain. Read status before
retrying.

## Interpret status

The top level contains `version`, `now` and `hosts`. Each host has a stable
`id`, display `label`, per-process `instance`, reachability, optional error,
resource sample and checks. An unreachable agent may retain its last check
names and history for context. Its present state is unknown. Reject stale
results even if the last recorded check was OK.

Check statuses are `ok`, `warning`, `critical` and `unknown`. Work phases are
`idle`, `queued`, `running` and `retrying`. During work a previous result can
remain visible. The timestamps use UTC. Durations and the next scheduled
delay are in milliseconds, with resource units indicated by field names.
See [the wire types](../src/model.rs) and [scheduling](scheduling.md) for
the fields and their lifetimes.

A successful [Git probe](probes.md#git-checkouts) adds a `git` object to
the current check. `branch` is null for detached HEAD. `head` holds a short
object ID or null before the first commit. `upstream` is the local tracking
name. Treat null `ahead` or `behind` as unavailable. `changed` counts
distinct paths. `staged`, `unstaged`, `untracked` and `conflicts` break
down the changes. `last_edit` is an optional UTC file timestamp.
`idle_seconds` is sampled on dirty trees and `warn_idle_seconds` is null
when idle warnings are disabled. History samples omit Git metadata.

Responses support gzip for clients that request it. A status read never
launches a probe. Concurrent readers can share an agent
snapshot for up to 750 ms. Recheck submission invalidates that cache. The
browser polls every five seconds when visible and every second while tracking
a batch. It slows down after errors and leaves accelerated tracking after
five minutes. A disconnected browser labels displayed checks unknown.
