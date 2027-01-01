use super::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use std::{fs, net::SocketAddr, process::Command, sync::Arc, time::SystemTime};
use tempfile::tempdir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UnixListener},
    time::sleep,
};
use tokio_rustls::TlsAcceptor;

const WAIT: Duration = Duration::from_secs(3);

fn prepare(input: &str, base: &Path) -> Probe {
    toml::from_str::<ProbeConfig>(input)
        .unwrap()
        .prepare(base)
        .unwrap()
}

fn probe(input: &str) -> Probe {
    prepare(input, Path::new("/"))
}

#[test]
fn strict_flattened_config_and_thresholds() {
    #[derive(Deserialize)]
    struct Check {
        name: String,
        #[serde(flatten)]
        probe: ProbeConfig,
    }
    let good = "name='ready'\ntype='http'\nurl='http://localhost/ready'\n";
    let check: Check = toml::from_str(good).unwrap();
    assert_eq!(check.name, "ready");
    assert_eq!(check.probe.prepare(Path::new("/")).unwrap().kind(), "http");
    assert!(toml::from_str::<Check>(&format!("{good}unknown=true")).is_err());
    for bad in [
        "type='tcp'\nhost='host'\nport=0",
        "type='disk'\npath='/'\nwarn_percent=2\ncritical_percent=10",
        "type='git'\npath='.'\nwarn_idle='0s'",
        "type='git'\npath='.'\nwarn_idle='500ms'",
        "type='file_age'\npath='x'\nwarn_age='10m'\ncritical_age='2m'",
        "type='systemd'\nunit='*.service'",
        "type='systemd'\nunit='test.timer'\nmode='oneshot'",
        "type='command'\nprogram='sh'",
        "type='http'\nurl='file:///etc/passwd'",
        "type='http'\nurl='https://user:passwd@invalid.example'",
        "type='http'\nurl='http://localhost'\nstatuses=[]",
        "type='http'\nurl='http://localhost'\nmetrics={http_status='/number'}",
        "type='http'\nurl='http://localhost'\nassertions={'/foo~3bar'=true}",
    ] {
        assert!(
            toml::from_str::<ProbeConfig>(bad)
                .unwrap()
                .prepare(Path::new("/"))
                .is_err(),
            "{bad}"
        );
    }
}

async fn fixture(response: String) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 2048];
        let _ = stream.read(&mut buffer).await.unwrap();
        let _ = stream.write_all(response.as_bytes()).await;
    });
    address
}

#[tokio::test]
async fn http_checks_one_reply_and_extracts_multiple_numbers() {
    let body = r#"{"ready":true,"lanes":[{"a/b":42,"depth":1.5}]}"#;
    let address = fixture(format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ))
    .await;
    let http = probe(&format!(
        r#"
        type = "http"
        url = "http://example.invalid:{}/ready?private=hidden"
        resolve = "127.0.0.1"
        assertions = {{ "/ready" = true }}
        metrics = {{ a = "/lanes/0/a~1b", depth = "/lanes/0/depth" }}
    "#,
        address.port()
    ));
    assert_eq!(http.target(), address.to_string());
    let result = http.run(WAIT).await;
    assert_eq!(result.status, Status::Ok);
    assert_eq!(result.metrics["http_status"], 200.0);
    assert_eq!(result.metrics["a"], 42.0);
    assert_eq!(result.metrics["depth"], 1.5);
    assert!(!result.message.contains("hidden"));
}

#[tokio::test]
async fn http_checks_expected_status_and_does_not_follow_redirects() {
    for code in [401, 302] {
        let addr = fixture(format!(
            "HTTP/1.1 {code} status\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n"
        ))
        .await;
        let result = probe(&format!(
            "type='http'\nurl='http://{addr}'\nstatuses=[401,302]"
        ))
        .run(WAIT)
        .await;
        assert_eq!(result.status, Status::Ok);
        assert_eq!(result.metrics["http_status"], f64::from(code));
    }
}

#[tokio::test]
async fn http_rejects_missing_assertions_invalid_and_oversized_json_without_echoing_input() {
    for body in [
        r#"{"private":"secret"}"#.to_string(),
        "secret".into(),
        " ".repeat(1_048_577),
    ] {
        let address = fixture(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ))
        .await;
        let result = probe(&format!(
            "type='http'\nurl='http://{address}'\nassertions={{'/private'='expected'}}"
        ))
        .run(WAIT)
        .await;
        assert_eq!(result.status, Status::Critical);
        assert!(!result.message.contains("secret"));
        assert!(!result.message.contains("expected"));
    }
}

#[tokio::test]
async fn tcp_and_unix_checks_distinguish_stale_socket_files() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let probe_tcp = probe(&format!(
        "type='tcp'\nhost='127.0.0.1'\nport={}",
        server.local_addr().unwrap().port()
    ));
    assert_eq!(probe_tcp.run(WAIT).await.status, Status::Ok);

    let dir = tempdir().unwrap();
    let path = dir.path().join("test.sock");
    let server = UnixListener::bind(&path).unwrap();
    let exists = prepare("type='unix'\npath='test.sock'", dir.path());
    let connect = prepare("type='unix'\npath='test.sock'\nconnect=true", dir.path());
    assert_eq!(connect.run(WAIT).await.status, Status::Ok);
    drop(server);
    // Other tests fork children concurrently. A child can briefly hold a duplicate
    // descriptor between fork and exec, delaying the final close of the listener.
    tokio::time::timeout(WAIT, async {
        while connect.run(WAIT).await.status == Status::Ok {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(exists.run(WAIT).await.status, Status::Ok);
    assert_eq!(connect.run(WAIT).await.status, Status::Critical);
}

#[tokio::test]
async fn disk_and_published_file_age() {
    let dir = tempdir().unwrap();
    let result = prepare("type='disk'\npath='.'", dir.path()).run(WAIT).await;
    assert!((0.0..=100.0).contains(&result.metrics["free_percent"]));
    assert_eq!(low_water(15.0, 15.0, 5.0), Status::Warning);
    assert_eq!(low_water(5.0, 15.0, 5.0), Status::Critical);
    let age = prepare(
        "type='file_age'\npath='state'\nwarn_age='1m'\ncritical_age='2m'",
        dir.path(),
    );
    assert_eq!(age.run(WAIT).await.status, Status::Critical);
    let file = fs::File::create(dir.path().join("state")).unwrap();
    for (seconds, expected) in [
        (1, Status::Ok),
        (80, Status::Warning),
        (180, Status::Critical),
    ] {
        file.set_modified(SystemTime::now() - Duration::from_secs(seconds))
            .unwrap();
        assert_eq!(age.run(WAIT).await.status, expected);
    }
}

#[tokio::test]
async fn command_uses_literal_arguments_and_bounded_opt_in_output() {
    let hidden = probe("type='command'\nprogram='/usr/bin/printf'\nargs=['private']");
    assert!(!hidden.run(WAIT).await.message.contains("private"));
    let echo = probe(
        "type='command'\nprogram='/usr/bin/printf'\nargs=['%s\\nsecret','$(echo bad)']\nshow_output=true",
    );
    assert_eq!(echo.run(WAIT).await.message, "$(echo bad)");
    // Keep the output above a pipe buffer without exceeding printf's field
    // width limit on systems that use uutils instead of GNU coreutils.
    let noisy = probe(&format!(
        "type='command'\nprogram='/usr/bin/printf'\nargs=['\\t{}','1']\nshow_output=true",
        "%010000d".repeat(10)
    ));
    let result = noisy.run(WAIT).await;
    assert_eq!(result.status, Status::Ok);
    assert_eq!(result.message, "0".repeat(256));
    for (code, expected) in [
        (0, Status::Ok),
        (1, Status::Warning),
        (2, Status::Critical),
        (3, Status::Unknown),
        (7, Status::Unknown),
    ] {
        let cmd = probe(&format!(
            "type='command'\nprogram='/bin/sh'\nargs=['-c','exit {code}']"
        ));
        assert_eq!(cmd.run(WAIT).await.status, expected);
    }
}

#[tokio::test]
async fn cancellation_kills_command_descendants() {
    let dir = tempdir().unwrap();
    let sentinel = dir.path().join("unexpected");
    let started = dir.path().join("started");
    let cmd = ProbeConfig::Command {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            r#"(touch "$1"; sleep 0.5; touch "$2") & wait"#.into(),
            "--".into(),
            started.display().to_string(),
            sentinel.display().to_string(),
        ],
        show_output: false,
    }
    .prepare(dir.path())
    .unwrap();
    let task = tokio::spawn(async move { cmd.run(WAIT).await });
    tokio::time::timeout(Duration::from_secs(1), async {
        while !started.exists() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    sleep(Duration::from_millis(600)).await;
    assert!(!sentinel.exists());
}

// Generate a short-lived private test chain at runtime so fixtures cannot expire in Git.
fn tls_fixture(dir: &Path) -> TlsAcceptor {
    let openssl = |args: &str| {
        let output = Command::new("openssl")
            .args(args.split_whitespace())
            .current_dir(dir)
            .output()
            .expect("openssl is required for TLS fixture tests");
        assert!(output.status.success(), "unable to generate TLS fixture");
    };
    openssl(
        "req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj /CN=fixture -keyout ca.key -out ca.pem -days 20 -addext basicConstraints=critical,CA:TRUE",
    );
    openssl(
        "req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj /CN=svc.invalid -keyout server.key -out server.csr",
    );
    fs::write(
        dir.join("extensions"),
        "subjectAltName=DNS:svc.invalid\nbasicConstraints=CA:FALSE\n",
    )
    .unwrap();
    openssl(
        "x509 -req -in server.csr -CA ca.pem -CAkey ca.key -set_serial 2 -days 12 -extfile extensions -out server.pem",
    );
    let cert = CertificateDer::from_pem_file(dir.join("server.pem")).unwrap();
    let key = PrivateKeyDer::from_pem_file(dir.join("server.key")).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(network::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

#[tokio::test]
async fn tls_and_https_preserve_hostname_and_check_trust_on_resolved_ip() {
    let dir = tempdir().unwrap();
    let acceptor = tls_fixture(dir.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            if let Ok(mut stream) = acceptor.accept(stream).await {
                let mut buffer = [0; 2048];
                if let Ok(1..) = stream.read(&mut buffer).await {
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            }
        }
    });
    for (name, trusted) in [
        ("svc.invalid", true),
        ("bad.invalid", true),
        ("svc.invalid", false),
    ] {
        let port = address.port();
        let ca = if trusted { "ca_file='ca.pem'" } else { "" };
        let verify = format!("resolve='127.0.0.1'\n{ca}");
        let tls = prepare(
            &format!("type='tls'\nhost='{name}'\nport={port}\n{verify}"),
            dir.path(),
        );
        let http = prepare(
            &format!("type='http'\nurl='https://{name}:{port}'\n{verify}"),
            dir.path(),
        );
        assert_eq!(http.target(), address.to_string());
        assert_eq!(tls.target(), http.target());
        let certificate = tls.run(WAIT).await;
        let health = http.run(WAIT).await;
        if name == "svc.invalid" && trusted {
            assert_eq!(certificate.status, Status::Warning);
            assert!((11.0..12.0).contains(&certificate.metrics["tls_days_remaining"]));
            assert_eq!(health.status, Status::Ok);
        } else {
            assert_eq!(certificate.status, Status::Critical);
            assert_eq!(health.status, Status::Critical);
        }
    }
    server.abort();
}

#[tokio::test]
async fn timeout_is_critical_and_never_leaks_query_data() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let http = probe(&format!(
        "type='http'\nurl='http://{address}/?token=hidden'"
    ));
    let cmd = probe("type='command'\nprogram='/bin/sleep'\nargs=['10']");
    for check in [http, cmd] {
        let result = check.run(Duration::from_millis(50)).await;
        assert_eq!(result.status, Status::Critical);
        assert!(result.message.contains("timed out"));
        assert!(!result.message.contains("hidden"));
    }
}

#[tokio::test]
async fn http_metric_limit_and_missing_value() {
    let address = fixture("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".into()).await;
    let mut config = format!("type='http'\nurl='http://{address}'\n[metrics]\n");
    for i in 0..31 {
        config.push_str(&format!("counter_{i} = '/missing'\n"));
    }
    let result = probe(&config).run(WAIT).await;
    assert_eq!(result.status, Status::Critical);
    assert_eq!(result.metrics.len(), 1);
    config.push_str("extra = '/missing'\n");
    assert!(
        toml::from_str::<ProbeConfig>(&config)
            .unwrap()
            .prepare(Path::new("/"))
            .is_err()
    );
}

#[tokio::test]
async fn verifies_a_response_header_without_submitting_work() {
    for (headers, expected) in [
        ("allow: POST\r\n", Status::Ok),
        ("", Status::Critical),
        ("Allow: GET\r\n", Status::Critical),
        ("Allow: POST\r\nAllow: DELETE\r\n", Status::Critical),
    ] {
        let addr = fixture(format!(
            "HTTP/1.1 405 Method Not Allowed\r\n{headers}Content-Length: 0\r\n\r\n"
        ))
        .await;
        let probe = probe(&format!(
            "type='http'\nurl='http://{addr}/builds'\nstatuses=[405]\nassert_headers={{Allow='POST'}}"
        ));
        let outcome = probe.run(WAIT).await;
        assert_eq!(outcome.status, expected);
        assert_eq!(outcome.metrics["http_status"], 405.0);
    }
}
