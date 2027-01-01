#!/usr/bin/env bash
# Optional smoke test against a private, socket-only PostgreSQL cluster.
set -euo pipefail
umask 077
cd "$(dirname "${BASH_SOURCE[0]}")/.."
binary=${SVCMON_BIN:-target/debug/svcmon}
work=$(mktemp -d /tmp/svcmon-pg.XXXXXXXX)
cleanup() {
    if [[ -e "$work/data/postmaster.pid" ]]; then
        pg_ctl -D "$work/data" -m fast -w stop || return 1
    fi
    rm -r -- "$work"
}
trap cleanup EXIT
unset PGHOST PGHOSTADDR PGDATABASE PGUSER PGSERVICE PGSERVICEFILE PGPORT PGOPTIONS
initdb --no-sync --auth-local=peer --auth-host=reject --no-locale -D "$work/data" >"$work/init.log"
pg_ctl -D "$work/data" -l "$work/server.log" -o "-c listen_addresses='' -k $work -p 55432" -w start
printf '[test]\nhost=%s\nport=55432\ndbname=postgres\n' "$work" >"$work/db.conf"
cat >"$work/test.toml" <<TOML
[retry]
attempts = 0
[[checks]]
id = "sql"
type = "command"
program = "$PWD/examples/check-postgres"
args = ["$work/db.conf", "test", "postgres"]
show_output = true
timeout = "6s"
TOML
run_check() {
    local code=0
    "$binary" -c "$work/test.toml" check --local sql >"$work/result" || code=$?
    cat "$work/result"
    [[ "$code" == "$1" ]]
    grep -qF "$2" "$work/result"
}
run_check 0 'Read-only query succeeded'
sed -i 's/"postgres"\]/"wrong"\]/' "$work/test.toml"
run_check 2 'unexpected database'
pg_ctl -D "$work/data" -m fast -w stop
run_check 2 'connection or query failed'
