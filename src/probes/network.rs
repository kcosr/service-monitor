use super::{low_water, resolve_path};
use crate::model::{Outcome, Status};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, Response, Url, redirect::Policy};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use x509_cert::{Certificate, der::Decode};

const BODY_LIMIT: usize = 1024 * 1024;

pub(super) fn address(host: &str, port: u16) -> Result<String> {
    ensure!(port != 0, "port must be nonzero");
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port).to_string());
    }
    ensure!(ServerName::try_from(host).is_ok(), "invalid host");
    Ok(format!("{}:{port}", host.to_ascii_lowercase()))
}

pub(super) async fn tcp(host: &str, port: u16) -> Outcome {
    match TcpStream::connect((host, port)).await {
        Ok(_) => Outcome::new(Status::Ok, "TCP connection established"),
        Err(_) => Outcome::new(Status::Critical, "TCP connection failed"),
    }
}

// This build uses ring. Select it explicitly without changing the process-wide default.
#[allow(deprecated)]
pub(super) fn provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    rustls::crypto::ring::default_provider().into()
}

/// Use an explicit trust bundle *instead of* the general system roots for private endpoints.
fn tls_config(ca: Option<&Path>) -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    if let Some(path) = ca {
        for cert in CertificateDer::pem_file_iter(path).context("cannot open CA file")? {
            roots
                .add(cert.context("invalid CA PEM")?)
                .context("invalid CA certificate")?;
        }
    } else {
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    }
    ensure!(!roots.is_empty(), "no trusted CA certificates found");
    let mut config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    // Require full handshakes to observe certificate rotations.
    config.resumption = rustls::client::Resumption::disabled();
    Ok(config)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    url: String,
    ca_file: Option<PathBuf>,
    resolve: Option<IpAddr>,
    #[serde(default = "default_status")]
    statuses: Vec<u16>,
    #[serde(default)]
    assert_headers: BTreeMap<String, String>,
    #[serde(default)]
    assertions: BTreeMap<String, Value>,
    #[serde(default)]
    metrics: BTreeMap<String, String>,
}

fn default_status() -> Vec<u16> {
    vec![200]
}

fn valid_pointer(path: &str) -> bool {
    (path.is_empty() || path.starts_with('/'))
        && path
            .split('~')
            .skip(1)
            .all(|part| part.starts_with(['0', '1']))
}

impl HttpConfig {
    pub(super) fn prepare(&self, base: &Path) -> Result<Http> {
        let url = Url::parse(&self.url).context("invalid HTTP URL")?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.port() != Some(0),
            "expected an HTTP(S) URL with a host and valid port"
        );
        ensure!(
            url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
            "HTTP credentials and fragments are unsupported"
        );
        ensure!(
            !self.statuses.is_empty() && self.statuses.iter().all(|s| (100..=599).contains(s)),
            "statuses must contain valid HTTP codes"
        );
        let mut headers = std::collections::HashSet::new();
        for (key, expected) in &self.assert_headers {
            let name = reqwest::header::HeaderName::from_bytes(key.as_bytes())
                .context("invalid response header name")?;
            ensure!(headers.insert(name), "duplicate response header assertion");
            reqwest::header::HeaderValue::from_str(expected)
                .context("invalid response header value")?;
        }
        ensure!(
            self.assertions
                .iter()
                .all(|(path, value)| valid_pointer(path)
                    && (value.is_string() || value.is_boolean() || value.is_number())),
            "assertions must map JSON Pointers to scalar expectations"
        );
        // Reserve one metric for the status of the response itself.
        ensure!(
            self.metrics.len() < 32,
            "at most 31 HTTP extraction metrics are allowed"
        );
        for (key, path) in &self.metrics {
            ensure!(
                !key.is_empty()
                    && key.len() <= 64
                    && key != "http_status"
                    && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                "invalid or reserved HTTP metric key"
            );
            ensure!(
                valid_pointer(path),
                "invalid JSON Pointer for HTTP metric {key}"
            );
        }
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            // A fresh connection checks the current listener and certificate each time.
            .pool_max_idle_per_host(0);
        if url.scheme() == "https" {
            let ca = self
                .ca_file
                .as_deref()
                .map(|p| resolve_path(base, p))
                .transpose()?;
            let mut config = tls_config(ca.as_deref())?;
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
            builder = builder.use_preconfigured_tls(config);
        } else {
            ensure!(self.ca_file.is_none(), "ca_file requires https");
        }
        if let Some(ip) = self.resolve {
            let domain = url
                .domain()
                .context("resolve requires an HTTP URL with a DNS name")?;
            let port = url.port_or_known_default().context("missing HTTP port")?;
            builder = builder.resolve(domain, SocketAddr::new(ip, port));
        }
        Ok(Http {
            url,
            client: builder.build()?,
            config: self.clone(),
        })
    }
}

#[derive(Debug)]
pub(super) struct Http {
    url: Url,
    client: Client,
    config: HttpConfig,
}

impl Http {
    pub(super) fn target(&self) -> String {
        let port = self
            .url
            .port_or_known_default()
            .expect("validated HTTP URL");
        match self.config.resolve {
            Some(ip) => SocketAddr::new(ip, port).to_string(),
            None => format!(
                "{}:{port}",
                self.url.host_str().expect("validated HTTP host")
            ),
        }
    }

    pub(super) async fn run(&self) -> Outcome {
        let response = match self.client.get(self.url.clone()).send().await {
            Ok(response) => response,
            Err(error) => {
                // Never format a reqwest error. It can contain URL parameters.
                let message = if error.is_connect() {
                    "Connection or TLS handshake failed"
                } else {
                    "HTTP request failed"
                };
                return Outcome::new(Status::Critical, message);
            }
        };
        let code = response.status().as_u16();
        let mut result = if !self.config.statuses.contains(&code) {
            Outcome::new(Status::Critical, format!("Unexpected HTTP {code}"))
        } else if self.config.assert_headers.iter().any(|(key, expected)| {
            // A second value changes the contract, even when the first value matches.
            let mut values = response.headers().get_all(key.as_str()).iter();
            values
                .next()
                .is_none_or(|v| v.as_bytes() != expected.as_bytes())
                || values.next().is_some()
        }) {
            Outcome::new(
                Status::Critical,
                format!("HTTP {code}, response header assertion failed"),
            )
        } else if self.config.assertions.is_empty() && self.config.metrics.is_empty() {
            // Status-only checks do not inspect potentially sensitive payloads.
            Outcome::new(Status::Ok, format!("HTTP {code}"))
        } else {
            match read_json(response).await {
                Ok(json) => self.evaluate(code, &json),
                Err(reason) => Outcome::new(Status::Critical, format!("HTTP {code}, {reason}")),
            }
        };
        result.metrics.insert("http_status".into(), code.into());
        result
    }

    fn evaluate(&self, code: u16, json: &Value) -> Outcome {
        let mut result = Outcome::new(Status::Ok, format!("HTTP {code}, JSON checks passed"));
        for (index, (path, expected)) in self.config.assertions.iter().enumerate() {
            if json.pointer(path) != Some(expected) {
                result.status = Status::Critical;
                result.message = format!("HTTP {code}, JSON assertion {} failed", index + 1);
                break;
            }
        }
        for (key, path) in &self.config.metrics {
            if let Some(value) = json
                .pointer(path)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
            {
                result.metrics.insert(key.clone(), value);
            } else if result.status == Status::Ok {
                result.status = Status::Critical;
                result.message = format!("HTTP {code}, missing or nonnumeric metric {key}");
            }
        }
        result
    }
}

async fn read_json(mut response: Response) -> Result<Value, &'static str> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "body read failed")? {
        if chunk.len() > BODY_LIMIT - bytes.len() {
            return Err("JSON body exceeds 1 MiB");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid JSON response")
}

#[derive(Debug)]
pub(super) struct Tls {
    name: ServerName<'static>,
    pub(super) address: String,
    client: std::sync::Arc<ClientConfig>,
    warn_days: u32,
    critical_days: u32,
}

impl Tls {
    pub(super) fn new(
        host: &str,
        port: u16,
        resolve: Option<IpAddr>,
        ca: Option<&Path>,
        warn_days: u32,
        critical_days: u32,
    ) -> Result<Self> {
        let address = resolve
            .map(|ip| SocketAddr::new(ip, port).to_string())
            .unwrap_or(address(host, port)?);
        let config = tls_config(ca)?;
        Ok(Self {
            name: ServerName::try_from(host.to_owned())?,
            address,
            client: config.into(),
            warn_days,
            critical_days,
        })
    }

    pub(super) async fn run(&self) -> Outcome {
        let Ok(socket) = TcpStream::connect(&self.address).await else {
            return Outcome::new(Status::Critical, "TCP connection failed");
        };
        let connector = TlsConnector::from(self.client.clone());
        let Ok(stream) = connector.connect(self.name.clone(), socket).await else {
            return Outcome::new(
                Status::Critical,
                "TLS handshake or certificate validation failed",
            );
        };
        let leaf = stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|chain| chain.first())
            .and_then(|der| Certificate::from_der(der.as_ref()).ok());
        let Some(leaf) = leaf else {
            return Outcome::new(Status::Unknown, "Could not read leaf certificate expiry");
        };
        let expires = leaf.tbs_certificate().validity().not_after.to_system_time();
        let days = expires
            .duration_since(SystemTime::now())
            .unwrap_or_default()
            .as_secs_f64()
            / 86400.0;
        let status = low_water(days, self.warn_days.into(), self.critical_days.into());
        let mut result = Outcome::new(status, format!("TLS certificate expires in {days:.1} days"));
        result.metrics.insert("tls_days_remaining".into(), days);
        result
    }
}
