//! Exercise the packaged binary, real listeners, TLS, CLI and scheduler together.
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};
use tempfile::tempdir;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    process::{Child, Command},
    time::timeout,
};

const SVCMON: &str = env!("CARGO_BIN_EXE_svcmon");
const TEST_LIMIT: Duration = Duration::from_secs(10);
const OK: &str = r#"
[[checks]]
id = "web"
type = "command"
program = "/usr/bin/true"
"#;

struct Daemon {
    process: Child,
    url: String,
}

impl Daemon {
    async fn start(
        dir: &Path,
        mode: &str,
        id: &str,
        port: u16,
        settings: &str,
        checks: &str,
    ) -> Self {
        let file = dir.join(format!("{id}.toml"));
        fs::write(
            &file,
            format!(
                r#"
[server]
listen = "127.0.0.1:{port}"
{settings}
[host]
id = "{id}"
[scheduler]
default_interval = "24h"
startup_jitter = "24h"
[retry]
attempts = 0
{checks}
"#
            ),
        )
        .unwrap();
        let mut process = Command::new(SVCMON)
            .kill_on_drop(true)
            .args(["-c"])
            .arg(file)
            .arg(mode)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut log = BufReader::new(process.stderr.take().unwrap()).lines();
        let line = timeout(TEST_LIMIT, log.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("server exited");
        let url = line
            .split_once(" listening at ")
            .unwrap_or_else(|| panic!("{line}"))
            .1
            .to_string();
        Self { process, url }
    }

    async fn stop(mut self) {
        kill(
            Pid::from_raw(self.process.id().unwrap() as i32),
            Signal::SIGTERM,
        )
        .unwrap();
        assert!(
            timeout(TEST_LIMIT, self.process.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

async fn cli(dir: &Path, args: &[&str], code: i32) -> Output {
    let mut command = Command::new(SVCMON);
    command
        .kill_on_drop(true)
        .env_remove("SVCMON_CONFIG")
        .current_dir(dir)
        .args(args);
    let out = timeout(TEST_LIMIT, command.output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    out
}

fn http() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(TEST_LIMIT)
        .build()
        .unwrap()
}

fn secret(path: &Path, value: &str) {
    fs::write(path, value).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test]
async fn dashboard_restricts_requests_and_coalesces_overlapping_runs() {
    let dir = tempdir().unwrap();
    let server = Daemon::start(
        dir.path(),
        "serve",
        "host",
        0,
        "allow_anonymous=true",
        r#"
[[checks]]
id = "job"
type = "command"
program = "/usr/bin/sleep"
args = ["0.6"]
"#,
    )
    .await;
    let client = http();
    for (path, marker) in [
        ("/", "Service Monitor"),
        ("/app.js", "/api/v1/"),
        ("/app.css", "font-family"),
    ] {
        let response = client
            .get(format!("{}{path}", server.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert!(
            response.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("frame-ancestors 'none'")
        );
        assert!(response.text().await.unwrap().contains(marker));
    }
    let status = format!("{}/api/v1/status", server.url);
    let url = format!("{}/api/v1/checks", server.url);
    let get = || client.get(&status);
    let post = || client.post(&url).header("X-Svcmon-Request", "1");
    assert_eq!(
        get()
            .header("Host", "external.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get()
            .header("X-Svcmon-Agent", "host")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .post(&url)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post()
            .header("Origin", "https://other.invalid")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post().body("{}").send().await.unwrap().status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    for payload in [
        json!([]),
        json!(["host", "job"]),
        json!({"host": null}),
        json!({"check":"job"}),
        json!({"program":"abc"}),
        json!({"host":"nope"}),
        json!({"host":"host","check":"nope"}),
    ] {
        let resp = post().json(&payload).send().await.unwrap();
        assert!(resp.status().is_client_error());
        assert!(resp.json::<Value>().await.unwrap()["error"].is_string());
    }
    let duplicate = post()
        .header("content-type", "application/json")
        .body(r#"{"host":"host","host":"host"}"#)
        .send()
        .await
        .unwrap();
    assert!(duplicate.status().is_client_error());
    let large = json!({"host":"a".repeat(1500)});
    assert_eq!(
        post().json(&large).send().await.unwrap().status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let before = get().send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(before["hosts"][0]["checks"][0]["run_count"], 0);
    let (all, one) = tokio::join!(
        post().json(&json!({})).send(),
        post().json(&json!({"host":"host", "check":"job"})).send()
    );
    let all = all.unwrap().json::<Value>().await.unwrap();
    assert_eq!(all["requests"][0]["run_count"], 1);
    assert_eq!(all, one.unwrap().json::<Value>().await.unwrap());
    let result = cli(
        dir.path(),
        &["check", "job", "--url", &server.url, "--json"],
        0,
    )
    .await;
    let data: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(data["hosts"][0]["checks"][0]["run_count"], 1);
    assert!(
        !String::from_utf8(result.stdout)
            .unwrap()
            .contains("/usr/bin/sleep")
    );
    server.stop().await;
}

#[tokio::test]
async fn single_host_cli_does_not_wait_on_unrelated_agents() {
    let dir = tempdir().unwrap();
    let slow = TcpListener::bind("127.0.0.1:0").await.unwrap();
    secret(&dir.path().join("peer.token"), &"p".repeat(48));
    let config = format!(
        r#"
[[agents]]
id = "peer"
url = "http://{}"
token_file = "peer.token"
timeout = "4s"
{OK}
"#,
        slow.local_addr().unwrap()
    );
    let server = Daemon::start(
        dir.path(),
        "serve",
        "local",
        0,
        "allow_anonymous=true",
        &config,
    )
    .await;
    let identity = http()
        .get(format!("{}/api/v1/identity", server.url))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let name = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let hostname = if service_monitor::config::valid_id(name.trim()) {
        name.trim()
    } else {
        "local"
    };
    assert_eq!(identity, json!({"hostname":hostname,"sessions":false}));
    cli(
        dir.path(),
        &["check", "web", "--url", &server.url, "--wait", "2s"],
        0,
    )
    .await;
    cli(
        dir.path(),
        &["status", "--host", "local", "--url", &server.url],
        0,
    )
    .await;
    assert!(
        timeout(Duration::from_millis(20), slow.accept())
            .await
            .is_err()
    );
    server.stop().await;
}

#[tokio::test]
async fn one_shot_reports_partial_batches_and_discards_private_output() {
    let dir = tempdir().unwrap();
    let config = dir.path().join("service-monitor.toml");
    fs::write(
        &config,
        format!(
            r#"
[history]
enabled = false
[retry]
attempts = 0
{OK}
[[checks]]
id = "slow"
type = "command"
program = "/usr/bin/sleep"
args = ["8"]
[[checks]]
id = "private"
type = "command"
program = "/usr/bin/echo"
args = ["not-for-display"]
"#
        ),
    )
    .unwrap();
    let result = cli(
        dir.path(),
        &["check", "--all", "--local", "--json", "--wait", "500ms"],
        3,
    )
    .await;
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(!text.contains("not-for-display"));
    let data: Value = serde_json::from_str(&text).unwrap();
    let checks = data["hosts"][0]["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 3);
    assert_eq!(checks[0]["status"], "ok");
    assert_eq!(checks[1]["status"], "unknown");
    assert_eq!(checks[2]["status"], "ok");
    assert!(checks.iter().all(|c| c["history"] == json!([])));
    let output = cli(dir.path(), &["check", "web", "--local", "--json"], 0).await;
    let one: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(one["hosts"][0]["checks"].as_array().unwrap().len(), 1);
}

async fn certificate(dir: &Path) {
    let output = Command::new("openssl")
        .args("req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj /CN=loopback -keyout tls.key -out cert.pem -days 1 -addext subjectAltName=IP:127.0.0.1 -addext basicConstraints=critical,CA:FALSE".split_whitespace())
        .current_dir(dir).output().await.expect("openssl required for test certificate");
    assert!(output.status.success(), "{output:?}");
}

#[tokio::test]
async fn tls_agent_authentication_recovery_and_partial_batches() {
    let dir = tempdir().unwrap();
    let path = dir.path();
    certificate(path).await;
    let token = "a".repeat(48);
    secret(&path.join("agent.token"), &token);
    secret(&path.join("dashboard.token"), &"d".repeat(48));
    let tls = "tls_cert = 'cert.pem'\ntls_key = 'tls.key'\ntoken_file = 'agent.token'";
    // Validate network binding without exposing a test service beyond loopback.
    fs::write(
        path.join("network.toml"),
        format!("[server]\nlisten='0.0.0.0:9137'\n{tls}"),
    )
    .unwrap();
    cli(path, &["-c", "network.toml", "config", "validate"], 0).await;
    cli(
        path,
        &["-c", "network.toml", "config", "validate", "--agent"],
        0,
    )
    .await;
    let agent = Daemon::start(path, "agent", "edge", 0, tls, OK).await;
    let url = &agent.url;
    let port = url.rsplit_once(':').unwrap().1.parse().unwrap();
    let dashboard = Daemon::start(
        path,
        "serve",
        "central",
        0,
        "token_file = 'dashboard.token'",
        &format!(
            r#"
[[agents]]
id = "edge"
label = "Edge host"
url = "{url}"
token_file = "agent.token"
ca_file = "cert.pem"
{OK}
"#
        ),
    )
    .await;
    let client = http();
    let endpoint = format!("{}/api/v1/status", dashboard.url);
    let get = || client.get(&endpoint);
    // The dashboard must never forward its own caller credentials or use the peer's for logins.
    assert_eq!(
        get().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get().bearer_auth(&token).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let ui = client
        .get(&dashboard.url)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(ui.contains("Service Monitor") && !ui.contains(&token));
    let trust = reqwest::Certificate::from_pem(&fs::read(path.join("cert.pem")).unwrap()).unwrap();
    let trusted = Client::builder()
        .no_proxy()
        .add_root_certificate(trust)
        .timeout(TEST_LIMIT)
        .build()
        .unwrap();
    let status = format!("{url}/api/v1/status");
    for endpoint in ["identity", "session"] {
        assert_eq!(
            trusted
                .get(format!("{url}/api/v1/{endpoint}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    let identity = client
        .get(format!("{}/api/v1/identity", dashboard.url))
        .send()
        .await
        .unwrap();
    assert_eq!(
        identity.json::<Value>().await.unwrap(),
        json!({"hostname":"central","sessions":false})
    );

    assert!(client.get(&status).send().await.is_err());
    assert_eq!(
        trusted.get(url).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        trusted.get(&status).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        trusted
            .get(&status)
            .bearer_auth(&token)
            .header("X-Svcmon-Agent", "wrong")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );

    let all = [
        "check",
        "--url",
        &dashboard.url,
        "--token-file",
        "dashboard.token",
        "--json",
        "--all",
    ];
    let first = cli(path, &all, 0).await;
    let data: Value = serde_json::from_slice(&first.stdout).unwrap();
    let hosts = data["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[1]["label"], "Edge host");
    assert_eq!(hosts[1]["checks"][0]["run_count"], 1);
    assert!(!String::from_utf8(first.stdout).unwrap().contains(&token));
    let original_id = &hosts[1]["instance"];
    agent.stop().await;

    // The failed submission must be visible alongside the successful local result.
    let partial: Value = serde_json::from_slice(&cli(path, &all, 3).await.stdout).unwrap();
    assert_eq!(partial["hosts"][0]["checks"][0]["run_count"], 2);
    assert!(partial["hosts"][1]["error"].is_string());
    let down = get()
        .bearer_auth("d".repeat(48))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(down["hosts"][1]["reachable"], false);
    assert_eq!(down["hosts"][1]["checks"][0]["stale"], true);
    assert_eq!(down["hosts"][1]["checks"][0]["status"], "unknown");

    // A new ticket invalidates the old failure immediately, even before the read cache expires.
    let new_agent = Daemon::start(path, "agent", "edge", port, tls, OK).await;
    let one = cli(
        path,
        &[
            "check",
            "--url",
            &dashboard.url,
            "--token-file",
            "dashboard.token",
            "--json",
            "--host",
            "edge",
            "web",
        ],
        0,
    )
    .await;
    let result: Value = serde_json::from_slice(&one.stdout).unwrap();
    let hosts = result["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_ne!(&hosts[0]["instance"], original_id);
    assert_eq!(
        hosts[0]["checks"][0]["history"].as_array().unwrap().len(),
        1
    );
    assert_eq!(hosts[0]["checks"][0]["status"], "ok");
    dashboard.stop().await;
    new_agent.stop().await;
}

#[tokio::test]
async fn browser_sessions_are_bound_to_the_configured_dashboard_origin() {
    const HOST: &str = "monitor.example.org:8443";
    const ORIGIN: &str = "https://monitor.example.org:8443";
    let dir = tempdir().unwrap();
    let token = "m".repeat(48);
    secret(&dir.path().join("operator.token"), &token);
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(token.as_bytes()));
    secret(
        &dir.path().join("operator.sha256"),
        &format!("sha256:{digest}\n"),
    );
    let settings = format!("token_sha256_file='operator.sha256'\npublic_origin='{ORIGIN}'");
    let server = Daemon::start(dir.path(), "serve", "host.example.org", 0, &settings, OK).await;
    let client = http();
    let endpoint = |suffix: &str| format!("{}/api/v1/{suffix}", server.url);
    let identity = || client.get(endpoint("identity"));
    let login = || {
        client
            .post(endpoint("session"))
            .header("Host", HOST)
            .bearer_auth(&token)
            .header("X-Svcmon-Request", "1")
    };
    let get = || client.get(endpoint("status")).header("Host", HOST);
    assert_eq!(
        get().bearer_auth(&digest).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let post = || {
        client
            .post(endpoint("checks"))
            .header("Host", HOST)
            .header("X-Svcmon-Request", "1")
            .json(&json!({}))
    };
    let logout = || {
        client
            .delete(endpoint("session"))
            .header("Host", HOST)
            .header("X-Svcmon-Request", "1")
    };

    // A proxy must preserve Host. No forwarded header can enable sessions.
    for (host, enabled) in [
        (HOST, true),
        ("monitor.example.org", false),
        ("alias.example.org:8443", false),
    ] {
        let response = identity()
            .header("Host", host)
            .header("X-Forwarded-Host", HOST)
            .header("X-Forwarded-Proto", "https")
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({"hostname": "host.example.org", "sessions": enabled})
        );
    }
    for denied in [
        login(),
        login().header("Origin", "http://monitor.example.org:8443"),
        login().header("Origin", "https://monitor.example.org"),
        login().header("Origin", ORIGIN).header("Origin", ORIGIN),
        login()
            .header("Origin", ORIGIN)
            .header("Sec-Fetch-Site", "cross-site"),
        login()
            .header("Origin", ORIGIN)
            .header("X-Svcmon-Request", "1"),
        client
            .post(endpoint("session"))
            .header("Host", HOST)
            .header("Origin", ORIGIN)
            .bearer_auth(&token),
        client
            .post(endpoint("session"))
            .header("Origin", ORIGIN)
            .header("X-Forwarded-Host", HOST)
            .header("X-Svcmon-Request", "1")
            .bearer_auth(&token),
    ] {
        let response = denied.json(&json!({"remember":true})).send().await.unwrap();
        assert!(response.status().is_client_error());
        assert!(!response.headers().contains_key("set-cookie"));
    }
    for body in [
        "{}",
        "[true]",
        r#"{"remember":1}"#,
        r#"{"remember":true,"remember":false}"#,
        r#"{"remember":true,"extra":true}"#,
    ] {
        let response = login()
            .header("Origin", ORIGIN)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert!(response.status().is_client_error());
        assert!(!response.headers().contains_key("set-cookie"));
    }

    let response = login()
        .header("Origin", ORIGIN)
        .json(&json!({"remember":false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.starts_with("__Host-svcmon="));
    assert!(cookie.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict"));
    assert!(!cookie.contains(&token));
    let id = cookie.split(';').next().unwrap();
    assert_eq!(
        get().header("Cookie", id).send().await.unwrap().status(),
        StatusCode::OK
    );
    for invalid in [
        get().header("Cookie", id).bearer_auth("wrong"),
        get().header("Cookie", format!("{id}; {id}")),
        get().header("Cookie", id).header("Cookie", id),
        get().header("Cookie", format!("{id}!")),
        client
            .get(endpoint("status"))
            .header("Cookie", id)
            .header("X-Forwarded-Host", HOST),
        post().header("Cookie", id),
        post()
            .header("Cookie", id)
            .header("Origin", "https://other.example.org"),
        logout().header("Cookie", id),
        client
            .post(endpoint("session"))
            .header("Host", HOST)
            .header("Origin", ORIGIN)
            .header("X-Svcmon-Request", "1")
            .header("Cookie", id)
            .json(&json!({"remember":true})),
    ] {
        assert!(invalid.send().await.unwrap().status().is_client_error());
    }
    assert_eq!(
        post()
            .header("Cookie", id)
            .header("Origin", ORIGIN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::ACCEPTED
    );

    // A fresh browser login replaces the presented session and lasts up to 400 days.
    let response = login()
        .header("Origin", ORIGIN)
        .header("Cookie", id)
        .json(&json!({"remember":true}))
        .send()
        .await
        .unwrap();
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=34560000"));
    let next = cookie.split(';').next().unwrap();
    assert_ne!(id, next);
    assert_eq!(
        get().header("Cookie", id).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get().header("Cookie", next).send().await.unwrap().status(),
        StatusCode::OK
    );
    for _ in 0..2 {
        let clear = logout()
            .header("Origin", ORIGIN)
            .header("Cookie", next)
            .send()
            .await
            .unwrap();
        assert_eq!(clear.status(), StatusCode::NO_CONTENT);
        assert!(
            clear.headers()["set-cookie"]
                .to_str()
                .unwrap()
                .ends_with("; Max-Age=0")
        );
        assert_eq!(
            get().header("Cookie", next).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    cli(
        dir.path(),
        &[
            "check",
            "web",
            "--url",
            &server.url,
            "--token-file",
            "operator.token",
        ],
        0,
    )
    .await;
    server.stop().await;
}
