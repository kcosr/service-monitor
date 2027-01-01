# Contributing to Service Monitor

For a bug report, include the output of `svcmon --version`, the platform,
what you expected and a small example that reproduces what happened.
Use fictional hostnames and remove private data, tokens and command output
before posting an [issue](https://github.com/kcosr/service-monitor/issues).
See [security reporting](SECURITY.md) for sensitive reports.

Keep pull requests focused. Describe the change, add regression coverage
for behavior changes and update the relevant examples, docs and
[unreleased notes](CHANGELOG.md). Include the checks you ran and any
limitations. Discuss larger changes in an issue first.

## Find the code

| Area | Entry points |
| --- | --- |
| Commands and HTTP | [CLI](src/main.rs), [client](src/client.rs), [server](src/server.rs), [sessions](src/server/sessions.rs) |
| Local checks | [TOML](src/config.rs), [probes](src/probes/mod.rs), [scheduler](src/scheduler.rs), [resources](src/metrics.rs) |
| Remote hosts and results | [Monitor](src/monitor.rs), [Rust types](src/model.rs), [browser types](web/src/model.ts) |
| Dashboard | [Application](web/src/App.tsx), [polling](web/src/useMonitor.ts), [browser tests](web/browser.mjs) |
| Phone | [Android build and device tests](apps/android/README.md#build-and-test) |

## Run the checks

Start with the [Linux build tools](README.md#quick-start), plus GNU Make,
Rustfmt, Clippy, the OpenSSL CLI for temporary certificates and `/usr/bin/git`
for disposable checkouts. Run commands from the repository root.
Leave `CARGO_TARGET_DIR` unset so the scripts find `target/`. Cargo builds
the dashboard in its own output directory. The web tests use a separate
`web/node_modules` installed by `make web-deps`.

```sh
make check
```

This runs Rust formatting, Clippy, unit and integration tests, TypeScript
checks, frontend lint and component tests. Use the committed lockfiles.
When changing a dependency, include and review the corresponding lockfile
update. Check [third-party notices](NOTICE) when changing bundled code.

### Browser tests and screenshots

Use installed Google Chrome, or set `CHROMIUM` to the absolute path of a
Chromium executable. These commands use the Playwright library in the web
lockfile.

```sh
make browser
make screenshots
```

- `make browser` uses the debug executable with separate temporary dashboard
  and agent processes. It exercises sign-in, rechecks, a lost agent,
  Git checkout warnings, responsive layouts and HTTPS sessions. Diagnostic
  screenshots in `web/test-results/` may show **local resource readings**.
  Keep them private.
- `make screenshots` builds the production web assets and supplies fixed
  example responses in Chromium. It replaces the desktop and mobile overviews
  and the HTTP and Git detail images in `docs/`. Review them at README width.
  The native Android connection screen is a separate device capture.

### PostgreSQL example

`make postgres` requires an unprivileged Linux account, `initdb` and
`pg_ctl` on `PATH` and `/usr/bin/psql`. It starts a disposable PostgreSQL
cluster on a private Unix socket with TCP disabled. It checks a successful
read-only query, a database name mismatch and a server outage.

See the [release checklist](docs/releasing.md) to test the optimized
executable and the [Android guide](apps/android/README.md) for the optional
client.
