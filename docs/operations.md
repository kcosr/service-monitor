# Running Service Monitor

Run one scheduler per monitored host. Start with `svcmon serve` and local
checks. Add an agent when a check must run from a second host, for example
to inspect its systemd units or test a database connection from its network.

## Configuration

Use trusted TOML files and explicit paths. Relative file names resolve
against the configuration directory. Check executable paths and the
filesystem paths displayed on host cards must be absolute. A host with no
checks can still report resources. Serving a dashboard requires either a
token or explicit permission for anonymous loopback access.

```toml
[server]
listen = "127.0.0.1:9137"
token_file = "local.token"

[host]
id = "central"
label = "Central host"
filesystems = ["/", "/var", "/data"]
```

| Setting | Meaning |
| --- | --- |
| `host.id` | Defaults to `local`. Use a distinct ID for each host in a dashboard |
| `host.label` | Display name, defaults to the ID. The dashboard can override an agent's label |
| `host.filesystems` | Up to 32 absolute paths, defaults to `["/"]`. Use `[]` to omit disk readings |
| `server.listen` | Numeric address and port, defaults to `127.0.0.1:9137` |
| `server.token_file` | One private bearer token for client and server use |
| `server.token_sha256_file` | Server-only verifier instead of `token_file`. Supply the actual token separately to clients |
| `server.allow_anonymous` | Defaults to false. Only valid for loopback dashboards without a token |
| `server.public_origin` | Optional canonical HTTPS origin for browser sessions. Requires a dashboard token |
| `server.tls_cert`, `server.tls_key` | PEM certificate chain and private key. Configure both for HTTPS |
| `[[checks]]` | Up to 256 checks per host, each with an ID and a [probe definition](probes.md) |
| `[[agents]]` | Up to eight remote agents per dashboard. Agents cannot have downstream agents |

IDs take 1–64 ASCII letters, digits, periods, underscores or hyphens and
start with a letter or digit. Check IDs are unique within one host. Labels,
names, group names and target keys are limited to 128 bytes. Unknown
configuration fields and invalid scheduling limits fail validation. See
[scheduling](scheduling.md) for the remaining settings.

The Linux resource sampler reads `/proc` and filesystem statistics every
five seconds. CPU needs two samples. Memory usage uses `MemAvailable` and
disk availability excludes reserved space. Missing filesystem readings flag
a partial sample. Samples older than 15 seconds become unavailable. Choose
local paths. A stuck mount can delay a kernel operation beyond the probe
timeout. A second filesystem read by the same check waits for a later run
after the outstanding operation returns.

## Protect access

Treat both the configuration and check programs as trusted code. The daemon
runs commands with its own privileges, even when an API caller triggers them.
Run under a dedicated unprivileged account if available. Restrict modification
of the binary, configuration, executable dependencies and their parent
directories to trusted administrators. Give the account only the read access
each check requires. Avoid administrator tokens, raw event data, secret
arguments and privileged command wrappers.

Set `listen` to the desired IP and port. The default is loopback. One-shot
checks use no listener. An agent always needs a token.

| Listener | Example | Access |
| --- | --- | --- |
| Local machine | `127.0.0.1:9137` or `[::1]:9137` | Token, or explicitly set `allow_anonymous = true` and omit `token_file` |
| Single interface | `192.0.2.20:9137` | Token and native TLS |
| All IPv4 or IPv6 interfaces | `0.0.0.0:9137` or `[::]:9137` | Token and native TLS. Restrict inbound traffic to intended clients |

Use anonymous mode only on a private machine. On shared machines require
a token even with an SSH tunnel or reverse proxy. Tokens permit both reading
and rechecking. Choose different random tokens for the operator and each
agent. The browser needs only the dashboard token. There is no per-user
authorization or durable audit trail.

A token file contains one bearer token of 6–512 characters, optionally
ending in a newline. Use ASCII letters, digits or `-._~+/=`. Reserve short
tokens for private testing. For shared or networked deployments, generate
32 random bytes encoded as hex.

Store tokens and TLS keys in regular files with mode `0400`, `0440`, `0600`
or `0640`. The final path component must not be a symlink. Grant group read
access only to a trusted service group. Protect agent tokens and trust
bundles on the dashboard host too.

For [the local example](../examples/local.toml), copy the configuration into
a private directory. Replace `allow_anonymous = true` with
`token_file = "local.token"` under `[server]`. From that directory, create
the token once. The subshell refuses to overwrite an existing file.

```sh
(set -eC; umask 077; openssl rand -hex 32 > local.token)
```

Use the edited configuration path with `-c` for both `serve` and client
commands. The browser asks for the token on the sign-in page. The CLI
reads it directly from the configured file.

### Keep the client token off the server

A dashboard or agent can read a verifier instead of a usable bearer token.
Use this only with a high-entropy randomly generated token. A plain SHA-256
digest is unsuitable for human-chosen passwords. Generate the following
file on the machine that holds the token, without printing it to the terminal.

```bash
(
  set -eC -o pipefail
  umask 077
  { printf 'sha256:'; tr -d '\r\n' < local.token | sha256sum | cut -d' ' -f1; } > local.sha256
)
```

Set `server.token_sha256_file = "local.sha256"` in place of
`server.token_file`. The file holds `sha256:` and 64 hex digits for the token
bytes excluding the final newline. Apply the same private-file permissions.
A digest cannot authenticate a request. Give callers the original token.
When connecting with the CLI, pass `--token-file` explicitly. Remote
`[[agents]]` entries also use the original token. Rotate the token and verifier
as a pair, and restart the service to load the new verifier.

## Browser sign-in

With a token and no `server.public_origin`, the browser keeps the token in memory
until sign-out or reload. To stay signed in across reloads, use a dedicated
HTTPS origin. One configuration for an HTTPS reverse proxy on the same host
is shown below.

```toml
[server]
listen = "127.0.0.1:9137"
token_file = "local.token"
public_origin = "https://monitor.example.org"

[host]
id = "edge01.example.org"
```

Terminate TLS at the proxy, route this hostname at the origin root and
preserve Host, Origin, Authorization, Cookie, Set-Cookie and X-Svcmon-Request.
Keep the listener accessible only to the proxy host. Do not cache responses.
Use the canonical external hostname in lowercase with no trailing slash.
Include a non-default HTTPS port in both the origin and forwarded Host.
Direct TLS deployments can use the same setting with their TLS listener.

When the browser connects to the configured origin, the sign-in form
exchanges the dashboard token for an opaque Secure, HttpOnly
cookie. The browser remembers the session automatically for up to 400 days
from sign-in, including across browser restarts. Sign out on shared devices.
Sign-out revokes the current session. The dashboard keeps sessions and check
history in memory, so restarting it clears both. The web app never writes
the token to local storage. See [session details](api.md#browser-sessions).

The public identity endpoint returns the configured host ID and session
availability. The sign-in form, header and tab title use that ID. With
`id = "local"` the server uses its Linux hostname if available. In a
multi-host dashboard, these identify the dashboard server and the cards
identify individual hosts.

## Try two processes on one machine

From the repository root, prepare a private directory and two tokens. Use a
fresh directory so existing tokens are preserved.

```sh
export PATH="$PWD/target/release:$PATH"
(
  set -eC
  umask 077
  mkdir -m 700 local
  cp examples/agent.toml examples/dashboard.toml local/
  openssl rand -hex 32 > local/edge.token
  openssl rand -hex 32 > local/dashboard.token
  svcmon -c local/agent.toml config validate --agent
  svcmon -c local/dashboard.toml config validate
)
```

Start each in a separate terminal from the repository root.

```sh
target/release/svcmon -c local/agent.toml agent
```

```sh
target/release/svcmon -c local/dashboard.toml serve
```

Open [the dashboard](http://127.0.0.1:9137/) and use the dashboard token.
Both cards share one machine's resources in this example. Each scheduler
has its own checks, limits and in-memory history.

```sh
target/release/svcmon -c local/dashboard.toml check --all
target/release/svcmon -c local/dashboard.toml check --host edge storage
target/release/svcmon -c local/dashboard.toml status --host edge --json
```

Stop the agent with Ctrl+C. The dashboard should mark it unreachable
without changing the local checks. Start it again and recheck. Its new
instance starts with empty history. Stop both with Ctrl+C when done.

## Connect separate hosts

For direct connections use a certificate with a subject alternative name
matching the URL, a private service token and a listener restricted to the
intended interface. Limit incoming connections to the dashboard host.
For example, replace the agent's server section with the following.

```toml
[server]
listen = "192.0.2.20:9138"
token_file = "edge.token"
tls_cert = "edge-chain.pem"
tls_key = "edge.key"
```

On the dashboard host, point the agent entry at that listener. Provision
the matching agent token privately on both sides. The TLS private key
stays on the agent. Install the issuing CA certificate on the dashboard host if the system
trust store does not already include it.

```toml
[[agents]]
id = "edge"
url = "https://edge.example.org:9138"
token_file = "edge.token"
ca_file = "monitor-ca.pem"
timeout = "3s"
```

The URL must be an origin without a path, query, credentials or fragment.
Only numeric loopback addresses may use HTTP, including a local connection
to an SSH tunnel. HTTPS checks the certificate name and chain. Omit
`ca_file` to use system roots. Redirects and environment proxies are
disabled. Agent timeouts range from 100 ms to 10 seconds, defaulting to 3
seconds. The agent's own `host.id` must match the ID configured on the
dashboard. A dashboard cannot forward another dashboard's agent traffic.

Use the same TLS settings on the dashboard if binding beyond loopback.
For an operator workstation an SSH tunnel also works while keeping the
dashboard bound to loopback.

```sh
ssh -N -L 9137:127.0.0.1:9137 operator@monitor.example.org
```

## Run under systemd

The [example template](../packaging/service-monitor@.service) expects a
binary at `/usr/local/bin/svcmon` and a suitable **existing** account.
Set `User=` to that account. Its sandbox denies home directory access, uses
a private temporary directory and prevents writes to normal system paths.
Verify each disk check and `host.filesystems` path from inside the unit.
In particular, `ProtectHome=yes` hides `/home`, `/root` and `/run/user`.
A disk reading can describe a replacement mount even when the check passes.
`PrivateTmp=yes` also changes what the monitor sees in `/tmp` and `/var/tmp`.
Choose paths that expose the intended filesystem to the service account.
Compare the reported capacity and available space with `df` on the host
before relying on the thresholds.

| Instance | Arguments | Configuration |
| --- | --- | --- |
| `service-monitor@serve.service` | `serve` | `/etc/service-monitor/serve.toml` |
| `service-monitor@agent.service` | `agent` | `/etc/service-monitor/agent.toml` |

1. Choose the role. Place the binary, edited template, configuration and
   private files at the intended paths. Install the template in
   `/etc/systemd/system/`.
2. Validate the chosen file as the service account. Use
   `svcmon -c /etc/service-monitor/serve.toml config validate` for a
   dashboard or `svcmon -c /etc/service-monitor/agent.toml config validate --agent`.
   Validation parses definitions and credentials without starting probes,
   contacting agents or binding a port.
3. Verify the unit using `systemd-analyze verify`, reload systemd's unit
   definitions, then enable and start only the selected instance. For
   example, use `systemctl enable --now service-monitor@serve.service`.
4. Verify the journal and `/healthz`. Use an authenticated `status` and
   `check --all` to verify the checks themselves. A successful liveness
   response alone cannot establish service health.

Verify a dashboard on the default loopback address with its explicit
configuration path. Run the CLI as an account authorized to read the token.

```sh
journalctl -u service-monitor@serve.service -n 30
curl --fail --noproxy '*' http://127.0.0.1:9137/healthz
svcmon -c /etc/service-monitor/serve.toml status
svcmon -c /etc/service-monitor/serve.toml check --all
```

For a wildcard listener or a TLS certificate that identifies a DNS name,
use the [explicit URL, token and CA options](api.md#choose-an-instance).
Use the corresponding unit, port and token when verifying an agent.

### Monitor a checkout under a home directory

For a [Git checkout](probes.md#git-checkouts) in a home directory, keep
other home files hidden. On a systemd host supporting these directives,
the following override exposes only the selected checkout through a
read-only bind mount. Set `User=` to its existing owner. If the checkout
is missing at startup the leading `-` allows the dashboard to start.
After restoring the missing path, restart the unit to establish the mount.
For a linked worktree, also expose its Git metadata and common repository
directory at the paths referenced by the worktree.

```ini
[Service]
ProtectHome=tmpfs
BindReadOnlyPaths=-/home/operator/code/project
```

This hides the actual `/home` filesystem from disk checks. To preserve
those checks, use `ProtectHome=read-only` and mask the individual home
with `TemporaryFileSystem=/home/operator:ro` instead of masking all homes.
Check the effective mounts and permissions as the service account.

## Upgrade and roll back

For changes, preserve the previous binary, configuration and matching
private files for rollback. Validate new inputs before restarting the
selected instance. Configuration, TLS material and tokens are read at
startup. Rotate an agent token on both sides together. A restart clears
local results. Check agent reachability and wait for fresh results. Restore
the prior inputs and restart the same instance if verification fails.
