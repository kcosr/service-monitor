#!/usr/bin/env bash
# Validate the shipped examples without running operator-configured commands.
set -euo pipefail
umask 077
cd "$(dirname "${BASH_SOURCE[0]}")/.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cp examples/{agent,dashboard,postgresql}.toml "$work/"
openssl rand -hex 32 > "$work/edge.token"
openssl rand -hex 32 > "$work/dashboard.token"
# The PostgreSQL example is a list of checks. Supply a server for validation.
printf '\n[server]\ntoken_file = "dashboard.token"\n' >> "$work/postgresql.toml"
binary=target/release/svcmon
"$binary" --version
"$binary" -c examples/local.toml config validate
"$binary" -c "$work/postgresql.toml" config validate
"$binary" -c "$work/agent.toml" config validate --agent
"$binary" -c "$work/dashboard.toml" config validate
