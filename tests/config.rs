use service_monitor::config::{Config, MAX_CHECKS, MAX_HISTORY};
use std::{fs, net::TcpListener, os::unix::fs::PermissionsExt, process::Command, time::Duration};
use tempfile::{TempDir, tempdir};

fn load(dir: &TempDir, source: &str) -> anyhow::Result<Config> {
    let path = dir.path().join("monitor.toml");
    fs::write(&path, source)?;
    Config::load(&path)
}

#[test]
fn defaults_relative_paths_and_check_overrides() {
    let dir = tempdir().unwrap();
    let config = load(
        &dir,
        r#"
        [[checks]]
        id = "published"
        type = "file_age"
        path = "data/latest"
        warn_age = "1h"
        critical_age = "2h"

        [[checks]]
        id = "worker"
        type = "tcp"
        host = "127.0.0.1"
        port = 8080
        target = "shared"
        interval = "1s"
        timeout = "100ms"
        retries = 0
    "#,
    )
    .unwrap();
    assert_eq!(config.host.id, "local");
    assert_eq!(config.server.listen.to_string(), "127.0.0.1:9137");
    let (jobs, limits) = config.prepare().unwrap();
    assert_eq!(
        jobs[0].target,
        dir.path().join("data/latest").to_str().unwrap()
    );
    assert_eq!(jobs[0].name, "published");
    assert_eq!(jobs[0].interval, Duration::from_secs(60));
    assert_eq!(jobs[0].timeout, Duration::from_secs(5));
    assert_eq!(jobs[0].retries, 1);
    assert_eq!(limits.max_samples, 360);
    assert_eq!(jobs[1].target, "shared");
    assert_eq!(jobs[1].interval, Duration::from_secs(1));
    assert_eq!(jobs[1].timeout, Duration::from_millis(100));
    assert_eq!(jobs[1].retries, 0);
}

#[test]
fn strict_toml_including_each_flattened_probe() {
    let dir = tempdir().unwrap();
    for source in [
        "[invalid",
        "typo=true",
        "[server]\nport=9100",
        "[scheduler]\ninterval='5s'",
    ] {
        assert!(load(&dir, source).is_err(), "{source}");
    }
    for fields in [
        "type='http'\nurl='http://127.0.0.1/ready'",
        "type='tls'\nhost='localhost'",
        "type='tcp'\nhost='localhost'\nport=80",
        "type='disk'\npath='/'",
        "type='unix'\npath='control.sock'",
        "type='file_age'\npath='stamp'\nwarn_age='1s'\ncritical_age='2s'",
        "type='git'\npath='.'",
        "type='systemd'\nunit='example.timer'",
        "type='command'\nprogram='/bin/true'",
    ] {
        let source = format!("[[checks]]\nid='demo'\n{fields}\n");
        load(&dir, &source).unwrap();
        assert!(
            load(&dir, &format!("{source}typo=true")).is_err(),
            "{fields}"
        );
    }
}

const AGENT: &str = "[[agents]]\nid='peer'\nurl='http://127.0.0.1:9137'\ntoken_file='peer.token'\n";

#[test]
fn reject_duplicate_ids_and_invalid_limits_during_preparation() {
    let dir = tempdir().unwrap();
    let check = "[[checks]]\nid='demo'\ntype='disk'\npath='/'\n";
    for source in [
        check.repeat(2),
        AGENT.repeat(2),
        format!("[host]\nid='peer'\n{AGENT}"),
        format!("{check}timeout='99ms'"),
        format!("{check}interval='25h'"),
        format!("{check}retries=6"),
        "[scheduler]\nmax_concurrency=0".into(),
        "[scheduler]\nmax_starts_per_second=101".into(),
        "[history]\nretention='2d'".into(),
        "[host]\nfilesystems=['relative']".into(),
    ] {
        assert!(load(&dir, &source).unwrap().prepare().is_err(), "{source}");
    }
}

#[test]
fn history_budget_applies_across_checks() {
    let dir = tempdir().unwrap();
    let mut source = String::from("[history]\nmax_samples=1440\n");
    for i in 0..MAX_CHECKS {
        source.push_str(&format!(
            "[[checks]]\nid='disk-{i}'\ntype='disk'\npath='/'\n"
        ));
    }
    let (jobs, limits) = load(&dir, &source).unwrap().prepare().unwrap();
    assert_eq!(jobs.len(), MAX_CHECKS);
    assert_eq!(limits.max_samples, MAX_HISTORY / MAX_CHECKS);
    source.push_str("[[checks]]\nid='extra'\ntype='disk'\npath='/'\n");
    assert!(load(&dir, &source).unwrap().prepare().is_err());
}

fn validate(dir: &TempDir, source: &str, agent: bool, expected: i32) -> String {
    let path = dir.path().join("monitor.toml");
    fs::write(&path, source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_svcmon"));
    cmd.arg("--config").arg(path).args(["config", "validate"]);
    if agent {
        cmd.arg("--agent");
    }
    let output = cmd.output().unwrap();
    let messages = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    assert_eq!(output.status.code(), Some(expected), "{messages}");
    messages
}

#[test]
fn validate_neither_binds_the_listener_nor_runs_the_command() {
    let dir = tempdir().unwrap();
    let sentinel = dir.path().join("ran");
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = format!(
        r#"
        [server]
        listen = "{}"
        allow_anonymous = true
        [[checks]]
        id = "sentinel"
        type = "command"
        program = "/usr/bin/touch"
        args = [{sentinel:?}]
        startup_jitter = "0s"
    "#,
        occupied.local_addr().unwrap()
    );
    assert!(validate(&dir, &config, false, 0).contains("dashboard"));
    assert!(!sentinel.exists());
}

#[test]
fn validate_honors_agent_policy_and_relative_credentials() {
    let dir = tempdir().unwrap();
    let key = dir.path().join("peer.token");
    fs::write(&key, "a".repeat(48)).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let server = "[server]\ntoken_file='peer.token'\n";
    assert!(validate(&dir, server, true, 0).contains("agent"));
    assert!(validate(&dir, &format!("{server}{AGENT}"), false, 0).contains("dashboard"));
    assert!(validate(&dir, "", true, 3).contains("token_file"));
    assert!(validate(&dir, &format!("{server}{AGENT}"), true, 3).contains("cannot proxy"));
    assert!(validate(&dir, &format!("{server}listen='0.0.0.0:9137'"), false, 3).contains("TLS"));
    assert!(validate(&dir, &format!("{server}tls_cert='only.pem'"), false, 3).contains("tls_key"));
    assert!(
        validate(
            &dir,
            &format!("{server}{AGENT}").replace("127.0.0.1", "192.0.2.1"),
            false,
            3
        )
        .contains("HTTPS")
    );
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    let error = validate(&dir, server, true, 3);
    assert!(error.contains("permissions"));
    assert!(!error.contains(&"a".repeat(48)));
}

#[test]
fn anonymous_and_browser_access_require_explicit_dashboard_policy() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("token");
    fs::write(&file, "b".repeat(48)).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let anon = "[server]\nallow_anonymous=true\n";
    let bearer = "[server]\ntoken_file='token'\n";
    assert!(validate(&dir, "", false, 3).contains("token_file"));
    validate(&dir, &format!("{anon}listen='[::1]:9000'"), false, 0);
    validate(&dir, anon, true, 3);
    validate(&dir, &format!("{anon}listen='0.0.0.0:9000'"), false, 3);
    validate(&dir, &format!("{bearer}allow_anonymous=true"), false, 3);
    let origin = "public_origin='https://example.org:8443'";
    validate(&dir, &format!("{anon}{origin}"), false, 3);
    validate(&dir, &format!("{bearer}{origin}"), true, 3);
    validate(&dir, &format!("{bearer}{origin}"), false, 0);
    for value in [
        "http://example.org",
        "https://example.org:0",
        "https://name@example.org",
        "https://example.org/path",
        "https://example.org?x",
        "https://example.org#x",
    ] {
        let config = format!("{bearer}public_origin='{value}'");
        assert!(validate(&dir, &config, false, 3).contains("public_origin"));
    }
}

#[test]
fn verifier_files_are_private_and_distinct_from_bearer_tokens() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("digest");
    let cfg = "[server]\ntoken_sha256_file='digest'\n";
    fs::write(&file, format!("sha256:{}\n", "ab".repeat(32))).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    validate(&dir, cfg, false, 0);
    validate(&dir, cfg, true, 0);
    validate(&dir, &format!("{cfg}allow_anonymous=true"), false, 3);
    validate(&dir, &format!("{cfg}token_file='digest'"), false, 3);
    validate(&dir, "[server]\ntoken_file='digest'", false, 3);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(validate(&dir, cfg, false, 3).contains("permissions"));
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    for invalid in [
        "a".repeat(64),
        "sha256:ab".into(),
        format!("sha256:{}", "zz".repeat(32)),
    ] {
        fs::write(&file, invalid).unwrap();
        assert!(validate(&dir, cfg, false, 3).contains("token_sha256_file"));
    }
}
