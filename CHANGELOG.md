# Changelog

## [Unreleased]

### Changed

- Dashboard, CLI and agent token files now accept 6–512 characters.
  The previous minimum was 32.

## [0.1.0] - 2027-01-01

### Added

- Run one-time health checks on Linux or keep a dashboard and scheduler
  running with the same `svcmon` executable. Connect up to eight agents.
- Check HTTP and JSON responses, TCP ports, TLS expiry, systemd services
  and timers, Unix sockets, disk space, file age and fixed commands.
- Inspect local Git checkouts without fetching. See pending changes and
  cached upstream counts, and get warnings for conflicts or idle edits.
- Inspect host resources and recent results in a browser. Recheck individual
  services or entire hosts from the dashboard, CLI or HTTP API.
- Stagger scheduled checks, limit concurrent work by host and target, and
  share pending runs across callers.
- Protect dashboards and agents with bearer tokens and TLS. Enable browser
  sessions on a dedicated HTTPS origin.
- Connect from Android 10 or later, directly or through a SOCKS5 proxy.

See the [quick start](README.md#quick-start) and
[deployment instructions](docs/operations.md) for initial setup.
