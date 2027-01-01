import assert from "node:assert/strict";
import { test } from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { CheckDetails, CheckRow } from "./Checks";
import { HostCard } from "./Hosts";
import type { Batch, Check, Dashboard, Host } from "./model";
import { ago, bytes, checksFor, duration, latency, matching, metricValue, noFilters, percent } from "./presentation";
import { progress } from "./useMonitor";
import { identity, request, signIn, signOut, Unauthorized } from "./api";

const now = "2026-06-19T14:03:00.000Z";
const earlier = "2026-06-19T14:02:00.000Z";

function probe(change: Partial<Check> = {}): Check {
  return {
    id: "db", name: "PostgreSQL readiness", kind: "command", group: "Data",
    status: "ok", phase: "idle", message: "Accepting connections", stale: false,
    checked_at: now, last_success: now, last_failure: null, status_since: earlier,
    consecutive_failures: 0, run_count: 8, duration_ms: 3, next_in_ms: 59_000,
    interval_ms: 60_000, timeout_ms: 3000, metrics: { exit_code: 0 },
    history: [
      { at: earlier, status: "ok", duration_ms: 12 },
      { at: now, status: "ok", duration_ms: 3 },
    ],
    ...change,
  };
}

function host(id: string, checks = [probe()]): Host {
  return {
    id, label: "Node " + id, instance: "instance-" + id, reachable: true, error: null,
    sampled_at: now, started_at: earlier, checks,
    metrics: {
      uptime_s: 92000, cpu_percent: null, cores: 2, load1: 1.1,
      memory_total_bytes: 2 ** 31, memory_available_bytes: 2 ** 30,
      filesystems: [{ path: "/srv", total_bytes: 2 ** 32, available_bytes: 2 ** 30, used_percent: 75 }],
    },
  };
}

function dashboard(...hosts: Host[]): Dashboard {
  return { now, version: "1", hosts };
}

test("unreachable, stale, unobserved and disconnected checks never appear healthy", () => {
  const data = dashboard(
    { ...host("a"), reachable: false },
    host("b", [probe({ stale: true })]),
    host("c", [probe({ checked_at: null })]),
    host("d"),
  );
  const rows = checksFor(data, false);
  assert.deepEqual(rows.map((row) => row.status), ["unknown", "unknown", "unknown", "ok"]);
  assert.ok(checksFor(data, true).every((row) => row.status === "unknown"));
  assert.equal(data.hosts[0]?.checks[0]?.status, "ok");
});

test("severity ordering is stable and filters combine host, group, status and query words", () => {
  const backup = probe({
    id: "dump", name: "Backup", kind: "file_age", status: "warning", message: "Late",
  });
  const data = dashboard(host("west", [probe(), backup]), host("east", [
    probe({ status: "critical" }), backup,
  ]));
  const rows = checksFor(data, false);
  assert.deepEqual(rows.map((row) => row.status), ["critical", "warning", "warning", "ok"]);
  const filters = { ...noFilters, host: "east", group: "Data", search: "  LATE  file age " };
  assert.deepEqual(matching(rows, filters), [rows[2]]);
  assert.deepEqual(matching(rows, { ...filters, status: "critical" }), []);
  assert.deepEqual(matching(rows, { ...filters, group: "Other" }), []);
});

test("Git shows cached tracking, counts, warning progress and UTC mtime without trusting branch markup", () => {
  const git = {
    branch: "feature/<demo>", head: "123abcd", upstream: "origin/main", ahead: 2, behind: 3,
    changed: 4, staged: 1, unstaged: 2, untracked: 1, conflicts: 0, last_edit: earlier,
    idle_seconds: 86400, warn_idle_seconds: 604800,
  };
  const check = probe({ kind: "git", git, group: "Repositories", message: "Git status" });
  const rows = checksFor(dashboard(host("west", [check])), false);
  assert.equal(matching(rows, { ...noFilters, search: "dirty ORIGIN/main 123abcd" }).length, 1);
  const render = (update: Partial<Check> = {}) => renderToStaticMarkup(
    <CheckDetails check={{ ...check, ...update }} offline={false} />,
  );
  const details = render();
  for (const text of ["feature/&lt;demo&gt;", "2 ahead", "3 behind", "4 changed files", "Idle for 1d",
    "2026-06-19 14:02:00 UTC", "Warning in 6d", "Upstream · cached"]) {
    assert.ok(details.includes(text), text);
  }
  assert.doesNotMatch(render({ stale: true }), /Upstream/);
  assert.match(render({ git: { ...git, idle_seconds: 604800 } }), /Idle limit reached/);
  assert.match(render({ git: { ...git, warn_idle_seconds: null } }), /Idle warnings are off/);
  const clean = render({ git: { ...git, changed: 0, idle_seconds: null, upstream: null, ahead: null, behind: null } });
  assert.match(clean, /No pending edits/);
  assert.match(clean, /No upstream configured/);
  assert.doesNotMatch(clean, /<progress|0 ahead/);
});

test("tickets match host, check and instance before comparing the run counter", () => {
  const data = dashboard(host("a"), host("b"), host("c"), { ...host("d"), reachable: false });
  const batch: Batch = {
    requests: data.hosts.map((item) => ({
      host: item.id, instance: item.id === "b" ? "before-restart" : item.instance,
      check: "db", run_count: item.id === "c" ? 9 : 7,
    })),
    errors: [],
  };
  batch.requests.push({ host: "a", instance: "instance-a", check: "missing", run_count: 1 });
  const waiting = progress(batch, data);
  assert.equal(waiting.complete, 1);
  assert.deepEqual(waiting.cancelled, ["b", "d", "a"]);
  assert.deepEqual([...waiting.pending], ["c/db"]);
  assert.equal(progress(batch, dashboard(host("c", [probe({ run_count: 9 })]))).complete, 1);
});

test("four disks fit without a disclosure and longer lists still collapse", () => {
  const item = host("a");
  const disks = item.metrics!.filesystems;
  const render = () => renderToStaticMarkup(
    <HostCard host={item} rows={checksFor(dashboard(item), false)}
      offline={false} disabled={false} recheck={() => {}} />,
  );
  for (const path of ["/var", "/home", "/data"]) disks.push({ ...disks[0]!, path });
  assert.doesNotMatch(render(), /Additional filesystems/);
  assert.match(render(), /data used/);
  disks.push({ ...disks[0]!, path: "/extra" });
  assert.match(render(), /Additional filesystems \(2\)/);
});

test("partial host metrics remain visible without claiming host health", () => {
  const item = { ...host("a"), error: "Some filesystems unavailable" };
  const rows = checksFor(dashboard(item), false);
  const html = renderToStaticMarkup(
    <HostCard host={item} rows={rows} offline={false} disabled={false} recheck={() => {}} />,
  );
  assert.match(html, /Incomplete/);
  assert.doesNotMatch(html, /Healthy/);
  assert.match(html, /Some filesystems unavailable/);
  assert.match(html, /1 GiB free/);
  assert.match(html, /CPU<\/dt><dd>—/);
});

test("offline rows have disabled actions and details render escaped text, metrics and recent runs", () => {
  const item = probe({ message: '<img src="invalid" />', kind: "file_age", metrics: { age_seconds: 60 } });
  const [row] = checksFor(dashboard(host("a", [item])), true);
  assert.ok(row);
  const html = renderToStaticMarkup(
    <CheckRow row={row} now={now} disabled pending={false} offline recheck={() => {}} />,
  );
  assert.match(html, /Unknown/);
  assert.match(html, /file age/);
  assert.match(html, /aria-label="Recheck PostgreSQL readiness on Node a" disabled/);
  const details = renderToStaticMarkup(<CheckDetails check={item} offline />);
  assert.doesNotMatch(details, /<img/);
  assert.match(details, /&lt;img/);
  assert.match(details, /Age<\/dt><dd>1m 0s/);
  assert.match(details, /Next in<\/dt><dd>—/);
  assert.ok(details.indexOf("3 ms") < details.indexOf("12 ms"));
});

test("display units account for unavailable measurements, clock skew and zero values", () => {
  assert.equal(bytes(0), "0 B");
  assert.equal(bytes(2 ** 30 * 2.5), "2.5 GiB");
  assert.equal(percent(null), "—");
  assert.equal(percent(0), "0%");
  assert.equal(metricValue("queue_seconds", 0.25), "0.25s");
  assert.equal(metricValue("queue_seconds", 0.0004), "<1 ms");
  assert.equal(metricValue("queue_seconds", 2.125), "2.125s");
  assert.equal(metricValue("queue_seconds", 0), "0s");
  assert.equal(metricValue("queue_seconds", 60), "1m 0s");
  assert.equal(duration(0), "0 ms");
  assert.equal(latency(0), "<1 ms");
  assert.equal(duration(1550), "1.55 s");
  assert.equal(ago(earlier, now), "1m ago");
  assert.equal(ago(now, earlier), "0s ago");
  assert.equal(ago(null, now), "Never");
});

test("status is anonymous by default and rechecks POST the selector to the same origin", async (t) => {
  const calls: { url: string; init: RequestInit }[] = [];
  t.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
    calls.push({ url, init });
    return init.method === "GET" ? Response.json(dashboard()) : Response.json({ requests: [], errors: [] }, { status: 202 });
  });
  const { signal } = new AbortController();
  await request({ kind: "anonymous" }, signal);
  const selectors = [{}, { host: "a" }, { host: "a", check: "db" }];
  for (const selector of selectors) await request({ kind: "bearer", token: "example" }, signal, selector);
  assert.equal(calls[0]?.url, "/api/v1/status");
  assert.equal(calls[0]?.init.method, "GET");
  assert.equal(new Headers(calls[0]?.init.headers).has("Authorization"), false);
  calls.slice(1).forEach(({ url, init }, index) => {
    const headers = new Headers(init.headers);
    assert.equal(url, "/api/v1/checks");
    assert.equal(init.method, "POST");
    assert.equal(init.body, JSON.stringify(selectors[index]));
    assert.equal(headers.get("X-Svcmon-Request"), "1");
    assert.equal(headers.get("Content-Type"), "application/json");
    assert.equal(headers.get("Authorization"), "Bearer example");
    assert.equal(init.mode, "same-origin");
    assert.equal(init.redirect, "error");
    assert.equal(init.credentials, "omit");
    assert.equal(init.cache, "no-store");
  });
});

test("HTTP errors and malformed status responses cannot replace valid data", async (t) => {
  const { signal } = new AbortController();
  const replies = [
    Response.json({ error: "Bad selection" }, { status: 400 }),
    new Response("<html>not a dashboard</html>"),
    Response.json({ hosts: [] }),
  ];
  t.mock.method(globalThis, "fetch", async () => replies.shift());
  await assert.rejects(request({ kind: "anonymous" }, signal, {}), /Bad selection/);
  await assert.rejects(request({ kind: "anonymous" }, signal), /Unexpected response/);
  await assert.rejects(request({ kind: "anonymous" }, signal), /Unexpected response/);
});

test("session sign-in exchanges the token once, then status and rechecks need only the cookie", async (t) => {
  const calls: { url: string; init: RequestInit }[] = [];
  t.mock.method(globalThis, "fetch", async (url: string, init: RequestInit) => {
    calls.push({ url, init });
    if (url.endsWith("identity")) return Response.json({ hostname: "edge-1", sessions: true });
    if (url.endsWith("session")) return new Response(null, { status: 204 });
    return init.method === "GET" ? Response.json(dashboard()) : Response.json({ requests: [], errors: [] }, { status: 202 });
  });
  const { signal } = new AbortController();
  const server = await identity(signal);
  assert.deepEqual(server, { hostname: "edge-1", sessions: true });
  await signIn("example");
  await request({ kind: "session" }, signal);
  await request({ kind: "session" }, signal, {});
  await signOut();
  await signIn("example");
  assert.deepEqual(calls.map(({ url, init }) => [url, init.method]), [
    ["/api/v1/identity", "GET"], ["/api/v1/session", "POST"], ["/api/v1/status", "GET"],
    ["/api/v1/checks", "POST"], ["/api/v1/session", "DELETE"], ["/api/v1/session", "POST"],
  ]);
  assert.equal(calls[1]?.init.body, '{"remember":true}');
  assert.equal(calls[5]?.init.body, '{"remember":true}');
  for (const { url, init } of calls) {
    const headers = new Headers(init.headers);
    const login = url.endsWith("/session") && init.method === "POST";
    assert.equal(headers.get("Authorization"), login ? "Bearer example" : null);
    assert.equal(headers.get("X-Svcmon-Request"), init.method === "GET" ? null : "1");
    assert.equal(init.credentials, url.endsWith("identity") ? "omit" : "same-origin");
    assert.equal(init.mode, "same-origin");
    assert.equal(init.redirect, "error");
  }
});

test("denied and unconfirmed session operations fail closed", async (t) => {
  const { signal } = new AbortController();
  const replies = [
    Response.json({ hostname: "monitor" }),
    new Response(null, { status: 401 }),
    new Response(null, { status: 401 }),
    new Response("<html>unexpected</html>"),
    new Response(null, { status: 503 }),
  ];
  t.mock.method(globalThis, "fetch", async () => replies.shift());
  await assert.rejects(identity(signal), /identify/);
  await assert.rejects(signIn("bad"), Unauthorized);
  await assert.rejects(request({ kind: "session" }, signal), Unauthorized);
  await assert.rejects(signIn("token"), /not confirmed/);
  await assert.rejects(signOut(), /503/);
});
