// Optional end-to-end test. Private instances, random loopback ports and disposable data.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { chmod, mkdir, mkdtemp, rm, utimes, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { chromium } from "playwright-core";

const binary = resolve(process.env.SVCMON_BIN || "../target/debug/svcmon");
const dir = await mkdtemp(join(tmpdir(), "svcmon-"));
const children = [];

async function tlsConfig() {
  // The session origin includes its exact port, so choose it before validation.
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
    "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
    "-keyout", "server.key", "-out", "server.pem"], { cwd: dir, stdio: "ignore" });
  await chmod(join(dir, "server.key"), 0o600);
  const socket = createServer().listen(0, "127.0.0.1");
  await once(socket, "listening");
  const listen = "127.0.0.1:" + socket.address().port;
  await new Promise((done) => socket.close(done));
  return `listen = "${listen}"
public_origin = "https://${listen}"
tls_cert = "server.pem"
tls_key = "server.key"`;
}

async function start(id, mode, checks, { anonymous = false, tls = false } = {}) {
  const token = randomBytes(32).toString("hex");
  await writeFile(join(dir, id + ".token"), token, { mode: 0o600 });
  const file = id + ".toml";
  await writeFile(join(dir, file), `
[server]
${tls ? await tlsConfig() : 'listen = "127.0.0.1:0"'}
${anonymous ? "allow_anonymous = true" : `token_file = "${id}.token"`}
[host]
id = "${id}"
[scheduler]
default_interval = "1h"
startup_jitter = "0s"
max_starts_per_second = 50
[retry]
attempts = 0
${checks}
`);
  const child = spawn(binary, ["-c", file, mode], { cwd: dir, stdio: ["ignore", "ignore", "pipe"] });
  children.push(child);
  const lines = createInterface({ input: child.stderr });
  const [first] = await Promise.race([
    once(lines, "line", { signal: AbortSignal.timeout(10000) }),
    once(child, "exit").then(([code]) => { throw Error(mode + " exited " + code); }),
  ]);
  const url = first.split(" listening at ")[1];
  assert.ok(url?.startsWith((tls ? "https" : "http") + "://127.0.0.1:"), first);
  return { child, url, token };
}

async function stop(child) {
  if (child.exitCode !== null || child.signalCode !== null || !child.pid) return;
  const exited = once(child, "exit", { signal: AbortSignal.timeout(5000) });
  child.kill("SIGTERM");
  try {
    const [code] = await exited;
    assert.equal(code, 0);
  } catch (error) {
    child.kill("SIGKILL");
    throw error;
  }
}

let browser;
try {
  const peer = await start("edge", "agent", `
[[checks]]
id = "disk"
name = "Data volume"
group = "Storage"
type = "disk"
path = "/"
warn_percent = 0.01
critical_percent = 0
[[checks]]
id = "receipt"
name = "Backup receipt"
type = "file_age"
group = "Storage"
path = "missing"
warn_age = "1h"
critical_age = "2h"
[[checks]]
id = "slow"
name = "Worker readiness"
type = "command"
program = "/usr/bin/sleep"
args = ["0.25"]
`);
  const dashboard = await start("central", "serve", `
[[agents]]
id = "edge"
url = "${peer.url}"
token_file = "edge.token"
[[checks]]
id = "http"
name = "Agent API"
type = "http"
url = "${peer.url}/healthz"
assertions = { "/status" = "ok" }
[[checks]]
id = "queue"
name = "Queue capacity"
type = "command"
program = "/usr/bin/false"
`);
  browser = await chromium.launch({
    ...(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : { channel: "chrome" }),
    args: ["--disable-gpu"],
  });
  const page = await browser.newPage({ viewport: { width: 1366, height: 840 } });
  page.setDefaultTimeout(12000);
  const errors = [];
  const posts = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("request", (r) => {
    assert.equal(new URL(r.url()).origin, dashboard.url);
    if (r.method() === "POST") posts.push(r.postDataJSON());
  });
  const button = (name) => page.getByRole("button", { name, exact: true });
  const signIn = async (token) => {
    await page.getByLabel("Access token").fill(token);
    await button("Sign in").click();
  };
  await page.goto(dashboard.url);
  await page.getByText("central", { exact: true }).waitFor();
  assert.equal(await page.title(), "central · Service Monitor");
  assert.equal(await page.getByRole("checkbox").count(), 0);
  await signIn(peer.token);
  await page.getByText(/Access denied/).waitFor();
  await signIn(dashboard.token);
  await page.getByRole("searchbox").waitFor();
  await page.reload();
  await page.getByLabel("Access token").waitFor();
  await signIn(dashboard.token);
  await button("Check all").click();
  await page.getByText("5 checks complete", { exact: true }).first().waitFor();
  await page.getByText("Backup receipt", { exact: true }).click();
  await page.getByText("Recent results", { exact: true }).waitFor();
  assert.ok(await page.locator("tbody tr").count() >= 1);
  await page.getByText("Backup receipt", { exact: true }).click();
  await button("Recheck Data volume on edge").click();
  await page.getByText("Check complete", { exact: true }).first().waitFor();
  await button("Recheck host central").click();
  await page.getByText("2 checks complete", { exact: true }).first().waitFor();
  assert.deepEqual(posts, [{}, {host: "edge", check: "disk"}, {host: "central"}]);
  await page.getByRole("searchbox").fill("volume");
  assert.equal(await page.getByRole("listitem").count(), 1);
  await button("Clear filters").click();
  await page.getByLabel("Filter by host").selectOption("edge");
  assert.equal(await page.getByRole("listitem").count(), 3);
  await button("Clear filters").click();
  await page.getByText("Agent API", { exact: true }).click();
  await page.getByText("HTTP status", { exact: true }).waitFor();
  await mkdir("test-results", { recursive: true });
  for (const width of [1366, 768, 375, 320]) {
    await page.setViewportSize({ width, height: 840 });
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.screenshot({ path: "test-results/live-" + width + ".png", fullPage: true });
  }
  await stop(peer.child);
  await page.getByText("Unreachable", { exact: true }).waitFor();
  assert.ok(await button("Recheck Data volume on edge").isDisabled());
  assert.ok(await button("Recheck host central").isEnabled());
  assert.deepEqual(await page.evaluate(() => [localStorage.length, sessionStorage.length]), [0, 0]);
  await button("Sign out").click();
  await page.getByLabel("Access token").waitFor();
  assert.deepEqual(errors, []);
  await page.close();
  await mobileSessions(browser);
  await repository(browser);
  console.log("Browser, remote agent, mobile sessions, anonymous mode and Git passed.");
} finally {
  await browser?.close();
  await Promise.all(children.map(stop));
  await rm(dir, { recursive: true, force: true });
}

async function repository(browser) {
  const root = join(dir, "checkout");
  await mkdir(root);
  const git = (...args) => execFileSync("/usr/bin/git", [
    "-c", "user.name=Test", "-c", "user.email=test@example.org", ...args,
  ], {cwd: root, env: {PATH: "/usr/bin:/bin", GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null"}});
  git("init", "-q", "-b", "feature/a-long-branch-name-for-small-displays");
  const file = join(root, "private-file");
  await writeFile(file, "first");
  git("add", ".");
  git("commit", "-qm", "private-subject");
  git("remote", "add", "origin", "https://example.invalid/project");
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  git("branch", "--set-upstream-to=origin/main");
  git("commit", "-qm", "local", "--allow-empty");
  await writeFile(file, "second");
  const old = new Date(Date.now() - 8 * 86400_000);
  await utimes(file, old, old);
  const server = await start("code", "serve", `
[[checks]]
id = "project"
name = "Project"
group = "Repositories"
type = "git"
path = "checkout"
warn_idle = "7d"
scan_clean = true
`, { anonymous: true });
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(12000);
  await page.goto(server.url);
  const row = page.getByRole("listitem");
  await row.locator(".pill.warning").waitFor();
  await page.getByRole("searchbox").fill("origin/main dirty");
  await row.getByText("Project").click();
  await row.getByText(/Idle limit reached/).waitFor();
  assert.match(await row.innerText(), /1 ahead/);
  assert.doesNotMatch(await row.innerText(), /private-file|private-subject|example.invalid/);
  assert.equal(await row.getByRole("progressbar").getAttribute("max"), "604800");
  for (const width of [1366, 940, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 900 });
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await row.screenshot({path: "test-results/git-" + width + ".png"});
  }
  await page.getByRole("button", { name: "Clear filters" }).click();
  await writeFile(file, "third");
  await page.getByRole("button", { name: "Recheck Project on code" }).click();
  await row.locator(".pill.ok").waitFor();
  await row.getByText(/Warning in/).waitFor();
  git("restore", "private-file");
  await page.getByRole("button", { name: "Check all" }).click();
  await row.getByText("No pending edits").waitFor();
  assert.equal(await row.getByRole("progressbar").count(), 0);
  await row.getByText(/Latest file edit/).waitFor();
  await row.getByText("Schedule and recent results").click();
  await row.getByText("Recent results", { exact: true }).waitFor();
  assert.deepEqual(errors, []);
  await page.close();
}

async function mobileSessions(browser) {
  const hostname = "monitor-west-01.production.example.test";
  const checks = Array.from({ length: 24 }, (_, index) => `
[[checks]]
id = "volume-${index}"
name = "Storage volume ${index}"
type = "disk"
path = "/"
group = "${index < 12 ? "Primary" : "Secondary"}"
warn_percent = 0.01
critical_percent = 0
`).join("\n");
  const server = await start(hostname, "serve", checks, { tls: true });
  let origin = server.url;
  const page = await browser.newPage({
    viewport: { width: 320, height: 675 }, isMobile: true, hasTouch: true, ignoreHTTPSErrors: true,
  });
  page.setDefaultTimeout(12_000);
  const context = page.context();
  const button = (name) => page.getByRole("button", { name, exact: true });
  const token = page.getByLabel("Access token");
  const signedIn = page.getByRole("searchbox");
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.on("request", (request) => {
    const url = new URL(request.url());
    assert.equal(url.origin, origin);
    if (url.pathname !== "/api/v1/session") assert.ok(!request.headers().authorization);
  });
  await page.goto(server.url);
  await token.waitFor();
  assert.equal(await page.title(), hostname + " · Service Monitor");
  assert.equal(await page.locator(".signin .hostname").innerText(), hostname);
  assert.equal(await page.getByRole("checkbox").count(), 0);
  await page.screenshot({ path: "test-results/mobile-login.png" });
  await token.fill(server.token);
  await button("Sign in").tap();
  await signedIn.waitFor();
  const [cookie] = await context.cookies();
  assert.ok(cookie?.secure && cookie.httpOnly && cookie.sameSite === "Strict");
  assert.ok(Math.abs(cookie.expires - Date.now() / 1000 - 400 * 86400) < 60);
  assert.equal(await page.evaluate(() => document.cookie), "");
  await page.reload();
  await signedIn.waitFor();
  await button("Sign out").tap();
  await token.waitFor();
  assert.equal((await context.cookies()).length, 0);
  await page.reload();
  await token.waitFor();
  await token.fill(server.token);
  await button("Sign in").tap();
  await signedIn.waitFor();
  const [persistent] = await context.cookies();
  assert.ok(Math.abs(persistent.expires - Date.now() / 1000 - 400 * 86400) < 60);
  await page.reload();
  await signedIn.waitFor();
  assert.equal(await page.locator("header .hostname").innerText(), hostname);
  assert.equal(await page.getByRole("listitem").count(), 24);
  for (const [width, height] of [[320, 675], [390, 844], [844, 390]]) {
    await page.setViewportSize({ width, height });
    await page.getByRole("listitem").last().scrollIntoViewIfNeeded();
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    assert.ok((await button("Check all").boundingBox()).y >= 0);
    assert.ok((await button("Sign out").boundingBox()).height >= 44);
    await page.screenshot({ path: "test-results/mobile-" + width + ".png" });
  }
  await page.setViewportSize({ width: 360, height: 720 });
  await page.getByRole("link", { name: "Back to overview" }).tap();
  await page.getByRole("button", { name: /All checks/ }).tap();
  await button("Filters").tap();
  await page.getByLabel("Filter by group").selectOption("Secondary");
  assert.equal(await page.getByRole("listitem").count(), 12);
  await button("Clear filters").tap();
  await button("Filters").tap();
  await signedIn.fill("volume 23");
  assert.equal(await page.getByRole("listitem").count(), 1);
  await button("Recheck Storage volume 23 on " + hostname).tap();
  await page.getByText("Check complete", { exact: true }).first().waitFor();
  await button("Clear filters").tap();
  await button("Check all").tap();
  await page.getByText("24 checks complete", { exact: true }).first().waitFor();
  assert.deepEqual(await page.evaluate(() => [localStorage.length, sessionStorage.length]), [0, 0]);
  await context.clearCookies();
  await button("Check all").tap();
  await token.waitFor();
  assert.equal(await page.getByRole("listitem").count(), 0);
  assert.equal(await token.inputValue(), "");
  await page.getByText(/expired/).waitFor();

  const anonymous = await start("public-demo", "serve", "", { anonymous: true });
  origin = anonymous.url;
  await page.goto(anonymous.url);
  await signedIn.waitFor();
  assert.equal(await page.title(), "public-demo · Service Monitor");
  assert.equal(await page.locator("header .hostname").innerText(), "public-demo");
  assert.equal(await button("Sign out").count(), 0);
  assert.deepEqual(errors, []);
  await page.close();
}
