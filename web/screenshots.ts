// Render the production dashboard with fixed, fictional API responses. No live hosts.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { chromium } from "playwright-core";
import type { Check, Dashboard, Host, Status } from "./src/model";

const version = /^version = "([^"]+)"/m.exec(readFileSync("../Cargo.toml", "utf8"))?.[1];
assert.ok(version);
const now = Date.parse("2026-12-10T14:32:18Z");
const ago = (seconds: number) => new Date(now - seconds * 1000).toISOString();
const gib = 2 ** 30;

function check(id: string, name: string, kind: string, group: string,
  status: Status, message: string, age: number, durations: number[],
  metrics: Record<string, number>): Check {
  const failed = status === "critical";
  const history = durations.map((duration_ms, i) => {
    const offset = durations.length - 1 - i;
    return { at: ago(age + offset * 60), duration_ms, status: failed && offset >= 2 ? "ok" as const : status };
  });
  return {
    id, name, kind, group, status, message, metrics, history,
    phase: "idle", stale: false, checked_at: ago(age),
    last_success: ago(age + (failed ? 120 : 0)), last_failure: failed ? ago(age) : null,
    status_since: ago(age + (failed ? 60 : 3600)), consecutive_failures: failed ? 2 : 0,
    run_count: 240, duration_ms: durations.at(-1)!, next_in_ms: (60 - age) * 1000,
    interval_ms: 60_000, timeout_ms: 3000,
  };
}

function host(label: string, cpu: number, load: number, memory: number,
  disks: [string, number, number][], checks: Check[]): Host {
  return {
    id: label + ".example.org", label, checks, instance: label, reachable: true, error: null,
    started_at: ago(14_400), sampled_at: ago(2),
    metrics: {
      uptime_s: label === "web-01" ? 1941000 : 920025,
      cpu_percent: cpu, load1: load, cores: 4, memory_total_bytes: 16 * gib,
      memory_available_bytes: Math.round((1 - memory / 100) * 16 * gib),
      filesystems: disks.map(([path, total, used_percent]) => ({
        path, used_percent, total_bytes: total * gib,
        available_bytes: Math.round(total * gib * (1 - used_percent / 100)),
      })),
    },
  };
}

const web = host("web-01", 18.4, 0.74, 41.2, [["/", 80, 32.8], ["/var", 160, 58.2]], [
  check("api", "API readiness", "http", "Web", "critical", "Unexpected HTTP 503", 6,
    [34, 40, 37, 49, 34, 41, 48, 44, 52, 34, 56, 72, 49, 58, 97, 152, 121], { http_status: 503 }),
  check("proxy", "Reverse proxy", "systemd", "Web", "ok", "active (running)", 14,
    [7, 10, 5, 6, 7, 5, 8, 6, 9, 6, 5, 7, 11, 9, 7, 8], { uptime_seconds: 68400 }),
  {
    ...check("site", "Site checkout", "git", "Repositories", "ok",
      "main (c02f9ad) · 3 changed, 1 staged, 1 unstaged, 1 untracked · idle 3days · " +
      "last edit 2026-12-07 14:31:53 UTC · 2 ahead, 1 behind (cached)", 25,
      [26, 42, 30, 41, 49, 35, 38, 31, 46, 61, 38, 27, 28, 34, 45, 29], {}),
    git: {
      branch: "main", head: "c02f9ad", upstream: "origin/main", ahead: 2, behind: 1,
      changed: 3, staged: 1, unstaged: 1, untracked: 1, conflicts: 0,
      last_edit: ago(3 * 86400 + 25), idle_seconds: 3 * 86400, warn_idle_seconds: 7 * 86400,
    },
  },
]);
const db = host("db-01", 26.1, 1.21, 63.5, [["/", 80, 44.2], ["/data", 1024, 72.6]], [
  check("cert", "Database certificate", "tls", "Database", "warning", "TLS certificate expires in 12.4 days", 32,
    [18, 28, 34, 22, 27, 25, 35, 31, 28, 22, 24, 39, 29, 27, 20, 26], { tls_days_remaining: 12.4 }),
  check("sql", "PostgreSQL query", "command", "Database", "ok", "Read-only query succeeded", 8,
    [21, 24, 19, 25, 29, 22, 16, 19, 31, 24, 27, 19, 16, 23, 19], { exit_code: 0 }),
  check("backup", "Backup receipt", "file_age", "Storage", "ok", "Modified 3h 12m ago", 45,
    [1, 1, 1, 1, 1, 1, 1, 1], { age_seconds: 11520 }),
]);
const snapshot: Dashboard = { version, now: ago(0), hosts: [web, db] };
const origin = "https://" + web.id;
const browser = await chromium.launch(
  process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : { channel: "chrome" },
);
try {
  for (const mobile of [false, true]) {
    const page = await browser.newPage({
      viewport: mobile ? { width: 390, height: 812 } : { width: 1320, height: 800 },
      deviceScaleFactor: 2, isMobile: mobile, hasTouch: mobile,
    });
    await page.route("**/*", (route) => {
      const url = new URL(route.request().url());
      assert.equal(url.origin, origin);
      switch (url.pathname) {
        case "/": return route.fulfill({ path: "dist/index.html" });
        case "/app.js": case "/app.css": return route.fulfill({ path: "dist" + url.pathname });
        case "/api/v1/identity": return route.fulfill({ json: { hostname: web.id, sessions: true } });
        case "/api/v1/status": return route.fulfill({ json: snapshot });
        default: throw Error("Unexpected dashboard request " + url.pathname);
      }
    });
    await page.goto(origin);
    const api = page.getByText("API readiness", { exact: true });
    await api.waitFor();
    assert.equal(await page.getByRole("listitem").count(), 6);
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    if (mobile) {
      await page.screenshot({ path: "../docs/dashboard-mobile.png" });
    } else {
      await page.screenshot({ path: "../docs/dashboard.png", fullPage: true });
      await api.click();
      await page.mouse.move(0, 0);
      await page.getByText("HTTP status", { exact: true }).waitFor();
      await page.locator("li.expanded").screenshot({ path: "../docs/check-details.png" });
      await api.click();
      await page.getByText("Site checkout", { exact: true }).click();
      await page.mouse.move(0, 0);
      await page.getByText(/Warning in 4d/).waitFor();
      await page.locator("li.expanded").screenshot({ path: "../docs/git-check.png" });
    }
    await page.close();
  }
} finally {
  await browser.close();
}
