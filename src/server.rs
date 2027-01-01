//! A dashboard serves the local checks plus selected agents. An agent only serves itself.
mod sessions;

use crate::{
    client::{AGENT_HEADER, REQUEST_HEADER, read_private, read_token},
    config::{Config, valid_id},
    model::{Dashboard, Selection},
    monitor::{Monitor, Remote},
};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State, rejection::JsonRejection},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{self, AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use axum_server::{
    Handle,
    tls_rustls::{RustlsAcceptor, RustlsConfig},
};
use hyper_util::rt::TokioTimer;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    net::{IpAddr, TcpListener},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::Semaphore,
};
use tower_http::compression::{CompressionLayer, CompressionLevel};

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

struct Access {
    digest: Option<[u8; 32]>,
    agent_id: Option<String>,
    hostname: String,
    sessions: Option<Arc<sessions::Sessions>>,
    slots: Semaphore,
}

// A verifier lets a server run without access to the token used by clients.
// The prefix cannot occur in a bearer token, so mixing the files fails closed.
fn read_token_digest(path: &std::path::Path) -> Result<[u8; 32]> {
    let bytes = read_private(path)?;
    let hex = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|value| value.trim_end_matches(['\r', '\n']).strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("expected sha256: and 64 hexadecimal digits in token_sha256_file")?;
    let mut digest = [0; 32];
    for (i, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)?;
    }
    Ok(digest)
}

impl Access {
    fn new(config: &Config, agent: bool) -> Result<Self> {
        let server = &config.server;
        let local = server.listen.ip().is_loopback();
        ensure!(
            !agent || config.agents.is_empty(),
            "an agent cannot proxy to other agents"
        );
        ensure!(
            local || server.tls_cert.is_some(),
            "listening beyond loopback requires TLS"
        );
        let digest = match (&server.token_file, &server.token_sha256_file) {
            (Some(_), Some(_)) => {
                bail!("set only one of server.token_file and server.token_sha256_file")
            }
            (Some(path), None) => {
                let token = read_token(&config.base.join(path))?;
                Some(Sha256::digest(token.as_bytes()).into())
            }
            (None, Some(path)) => Some(read_token_digest(&config.base.join(path))?),
            (None, None) => None,
        };
        ensure!(
            !server.allow_anonymous || (local && !agent && digest.is_none()),
            "server.allow_anonymous is only for loopback dashboards without a token"
        );
        ensure!(
            digest.is_some() || server.allow_anonymous,
            "configure server.token_file or server.token_sha256_file, or explicitly allow an anonymous loopback dashboard"
        );
        ensure!(
            server.public_origin.is_none() || (!agent && digest.is_some()),
            "server.public_origin requires a dashboard with a token"
        );
        let sessions = server
            .public_origin
            .as_deref()
            .map(sessions::Sessions::new)
            .transpose()
            .context("invalid server.public_origin")?
            .map(Arc::new);
        let mut hostname = config.host.id.clone();
        if hostname == "local"
            && let Ok(name) = fs::read_to_string("/proc/sys/kernel/hostname")
            && valid_id(name.trim())
        {
            hostname = name.trim().to_owned();
        }
        Ok(Self {
            digest,
            hostname,
            sessions,
            agent_id: agent.then(|| config.host.id.clone()),
            slots: Semaphore::new(16),
        })
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        let Some(digest) = &self.digest else {
            return true;
        };
        let Some(token) = headers
            .get(AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
        else {
            return false;
        };
        bool::from(digest.ct_eq(&Sha256::digest(token.as_bytes())))
    }
}

async fn tls_config(config: &Config) -> Result<Option<RustlsConfig>> {
    match (&config.server.tls_cert, &config.server.tls_key) {
        (Some(cert), Some(key)) => {
            let cert = fs::read(config.base.join(cert)).context("cannot read TLS certificate")?;
            let key = read_private(&config.base.join(key))?;
            Ok(Some(
                RustlsConfig::from_pem(cert, key)
                    .await
                    .context("invalid TLS certificate or key")?,
            ))
        }
        (None, None) => Ok(None),
        _ => bail!("set both server.tls_cert and server.tls_key"),
    }
}

fn error(code: StatusCode, message: &str) -> Response {
    (code, Json(json!({"error": message}))).into_response()
}

fn local_authority(host: &str) -> bool {
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let name = authority.host().trim_matches(['[', ']']);
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

// Use the actual Host. Forwarded headers are untrusted, even on loopback.
// Absolute-form requests must agree with Host and may not override it.
fn authority(request: &Request) -> Option<&str> {
    let headers = request.headers();
    let host = match headers.get(HOST) {
        Some(value) => value.to_str().ok()?,
        // HTTP/2 normally uses :authority instead of a Host field.
        None if request.version() == axum::http::Version::HTTP_2 => {
            request.uri().authority()?.as_str()
        }
        None => return None,
    };
    if headers.get_all(HOST).iter().count() > 1
        || host.contains(['@', ','])
        || request
            .uri()
            .authority()
            .is_some_and(|value| value.as_str() != host)
    {
        return None;
    }
    Some(host)
}

async fn identity(State(access): State<Arc<Access>>, request: Request) -> Json<serde_json::Value> {
    let enabled = access
        .sessions
        .as_ref()
        .is_some_and(|sessions| authority(&request).is_some_and(|host| sessions.matches(host)));
    Json(json!({"hostname": access.hostname, "sessions": enabled}))
}

async fn guard(State(access): State<Arc<Access>>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    let Some(host) = authority(&request) else {
        return error(StatusCode::BAD_REQUEST, "Expected one unambiguous host");
    };
    if [
        AUTHORIZATION.as_str(),
        ORIGIN.as_str(),
        CONTENT_TYPE.as_str(),
        AGENT_HEADER,
        REQUEST_HEADER,
        "sec-fetch-site",
    ]
    .iter()
    .any(|name| headers.get_all(*name).iter().count() > 1)
    {
        return error(StatusCode::BAD_REQUEST, "Ambiguous request headers");
    }
    // Anonymous loopback must not accept a DNS name pointing at the loopback listener.
    if access.digest.is_none() && !local_authority(host) {
        return error(StatusCode::FORBIDDEN, "Use localhost or a loopback address");
    }
    let session_endpoint = request.uri().path() == sessions::PATH;
    let browser = access.sessions.as_ref().filter(|s| s.matches(host));
    if session_endpoint && browser.is_none() {
        return error(StatusCode::FORBIDDEN, "Unexpected browser host");
    }
    // Explicit Authorization takes precedence. An invalid bearer must never fall
    // back to a cookie. Session creation always requires a fresh bearer.
    let use_cookie = browser.is_some() && !headers.contains_key(AUTHORIZATION);
    let key = if session_endpoint || use_cookie {
        match sessions::cookie(headers) {
            Ok(key) => key,
            Err(()) => return error(StatusCode::BAD_REQUEST, "Malformed session cookie"),
        }
    } else {
        None
    };
    let cookie_auth = !session_endpoint
        && use_cookie
        && key.is_some_and(|key| browser.is_some_and(|s| s.valid(key)));
    // Logout also clears expired and missing cookies. It still requires same-origin proof.
    let logout = session_endpoint && request.method() == Method::DELETE;
    if !logout && !cookie_auth && !access.authorized(headers) {
        let mut result = error(StatusCode::UNAUTHORIZED, "Bearer token required");
        result
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return result;
    }
    if let Some(agent) = headers.get(AGENT_HEADER)
        && !access
            .agent_id
            .as_ref()
            .is_some_and(|id| id.as_bytes() == agent.as_bytes())
    {
        return error(
            StatusCode::CONFLICT,
            "Unexpected agent identity or server mode",
        );
    }
    if matches!(*request.method(), Method::POST | Method::DELETE) {
        let origin = headers.get(ORIGIN);
        let same_site = if session_endpoint || cookie_auth {
            browser.is_some_and(|sessions| origin.is_some_and(|o| o == sessions.origin.as_str()))
        } else {
            origin.is_none_or(|value| {
                value.to_str().ok().is_some_and(|v| {
                    v.strip_prefix("https://")
                        .or_else(|| v.strip_prefix("http://"))
                        == Some(host)
                })
            })
        };
        if !same_site
            || headers.get(REQUEST_HEADER).is_none_or(|h| h != "1")
            || headers
                .get("sec-fetch-site")
                .is_some_and(|h| h != "same-origin" && h != "none")
        {
            return error(StatusCode::FORBIDDEN, "Expected a same-origin request");
        }
    }
    if session_endpoint {
        request.extensions_mut().insert(sessions::Presented(key));
    }
    let Ok(_permit) = access.slots.try_acquire() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Server busy");
    };
    tokio::time::timeout(Duration::from_secs(12), next.run(request))
        .await
        .unwrap_or_else(|_| error(StatusCode::GATEWAY_TIMEOUT, "Request timed out"))
}

async fn standard_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

async fn status(State(monitor): State<Arc<Monitor>>) -> Json<Dashboard> {
    Json(monitor.status(None).await)
}

async fn host_status(
    State(monitor): State<Arc<Monitor>>,
    axum::extract::Path(host): axum::extract::Path<String>,
) -> Response {
    let data = monitor.status(Some(&host)).await;
    if data.hosts.is_empty() {
        error(StatusCode::NOT_FOUND, "Unknown host")
    } else {
        Json(data).into_response()
    }
}

async fn request_checks(
    State(monitor): State<Arc<Monitor>>,
    payload: Result<Json<Selection>, JsonRejection>,
) -> Response {
    let Json(selection) = match payload {
        Ok(value) => value,
        Err(err) => {
            return error(
                err.status(),
                "Expected a JSON object with optional host and check IDs",
            );
        }
    };
    if !selection.host.as_deref().is_none_or(valid_id)
        || !selection.check.as_deref().is_none_or(valid_id)
        || (selection.check.is_some() && selection.host.is_none())
    {
        return error(
            StatusCode::BAD_REQUEST,
            "Specify a valid host and optional check ID",
        );
    }
    match monitor.request(&selection).await {
        Ok(batch) => (StatusCode::ACCEPTED, Json(batch)).into_response(),
        Err(_) => error(StatusCode::NOT_FOUND, "Unknown host or check"),
    }
}

fn asset(content_type: &'static str, content: &'static str) -> impl IntoResponse {
    ([(CONTENT_TYPE, content_type)], content)
}

fn router(monitor: Arc<Monitor>, access: Access) -> Router {
    let access = Arc::new(access);
    let mut api = Router::new()
        .route("/api/v1/status", get(status))
        .route("/api/v1/status/{host}", get(host_status))
        .route("/api/v1/checks", post(request_checks));
    if let Some(sessions) = &access.sessions {
        api = api.merge(
            Router::new()
                .route(
                    sessions::PATH,
                    post(sessions::login).delete(sessions::logout),
                )
                .with_state(sessions.clone()),
        );
    }
    let mut router = api
        .route_layer(middleware::from_fn_with_state(access.clone(), guard))
        .layer(DefaultBodyLimit::max(1024))
        .route("/healthz", get(|| async { Json(json!({"status":"ok"})) }));
    if access.agent_id.is_none() {
        router = router
            .merge(
                Router::new()
                    .route("/api/v1/identity", get(identity))
                    .with_state(access),
            )
            .route(
                "/",
                get(|| async {
                    asset(
                        "text/html; charset=utf-8",
                        include_str!(concat!(env!("OUT_DIR"), "/web/dist/index.html")),
                    )
                }),
            )
            .route(
                "/app.js",
                get(|| async {
                    asset(
                        "text/javascript; charset=utf-8",
                        include_str!(concat!(env!("OUT_DIR"), "/web/dist/app.js")),
                    )
                }),
            )
            .route(
                "/app.css",
                get(|| async {
                    asset(
                        "text/css; charset=utf-8",
                        include_str!(concat!(env!("OUT_DIR"), "/web/dist/app.css")),
                    )
                }),
            );
    }
    router
        .fallback(|| async { error(StatusCode::NOT_FOUND, "Unknown endpoint") })
        .layer(CompressionLayer::new().quality(CompressionLevel::Fastest))
        .layer(middleware::from_fn(standard_headers))
        .with_state(monitor)
}

pub async fn run(config: Config, agent: bool, validate: bool) -> Result<()> {
    let (jobs, limits) = config.prepare()?;
    let access = Access::new(&config, agent)?;
    let tls = tls_config(&config).await?;
    let remotes = Remote::prepare(&config)?;
    let mode = if agent { "agent" } else { "dashboard" };
    if validate {
        println!(
            "Valid {mode} configuration for {} ({} checks, {} agents)",
            config.host.id,
            jobs.len(),
            remotes.len()
        );
        return Ok(());
    }
    // Acquire the listener before starting the scheduler. A failed second start should do no work.
    let listener = TcpListener::bind(config.server.listen)
        .with_context(|| format!("cannot bind {}", config.server.listen))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let handle = Handle::new();
    let mut server = axum_server::from_tcp(listener)?.handle(handle.clone());
    server
        .http_builder()
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10));
    let monitor = Arc::new(Monitor::start(config.host, jobs, limits, remotes, true));
    let app = router(monitor.clone(), access).into_make_service();
    let scheme = if tls.is_some() { "https" } else { "http" };
    tracing::info!("Service Monitor {mode} listening at {scheme}://{address}");
    let shutdown = tokio::spawn(async move {
        tokio::select! { _ = terminate.recv() => {}, _ = interrupt.recv() => {} }
        handle.graceful_shutdown(Some(Duration::from_secs(3)));
    });
    let result = match tls {
        Some(config) => {
            server
                .acceptor(RustlsAcceptor::new(config))
                .serve(app)
                .await
        }
        None => server.serve(app).await,
    };
    shutdown.abort();
    monitor.shutdown().await;
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[test]
    fn reject_ambiguous_authorities_and_accept_http2_pseudo_header() {
        let request = |uri| Request::builder().uri(uri);
        let duplicate = request("/")
            .header(HOST, "one")
            .header(HOST, "one")
            .body(Body::empty())
            .unwrap();
        let mismatch = request("https://one/")
            .header(HOST, "two")
            .body(Body::empty())
            .unwrap();
        let http2 = request("https://one:8443/")
            .version(axum::http::Version::HTTP_2)
            .body(Body::empty())
            .unwrap();
        assert_eq!(authority(&duplicate), None);
        assert_eq!(authority(&mismatch), None);
        assert_eq!(authority(&http2), Some("one:8443"));
    }
}
