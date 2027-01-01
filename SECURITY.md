# Reporting security issues

Please keep sensitive details out of public issues, pull requests and build
logs. Use **Report a vulnerability** on the repository's
[Security page](https://github.com/kcosr/service-monitor/security) when
available. If private reporting is unavailable, open an issue requesting a
private contact channel without describing the problem.

Include the affected version, operating system, the component involved and
the impact. Use a minimal example with synthetic data. Omit real hostnames,
tokens, cookies, private keys and raw monitoring output.

## Operating boundaries

- Anyone with dashboard access can read results and request checks. Use a
  token on shared machines, even on loopback. See [access controls](docs/operations.md#protect-access).
- Treat configuration files and [command probes](docs/probes.md#fixed-commands)
  as trusted code. Commands run as the service account. Check summaries
  and opt-in output are visible to clients.
- Monitor only [trusted Git checkouts](docs/probes.md#git-checkouts).
  Clients can see branch and upstream names, the short commit ID, change
  counts and file activity timestamps.
- Use separate tokens for the dashboard and each agent. When rotating a
  credential, update both sides and restart the affected processes.
  Restarting the dashboard invalidates all browser sessions.
