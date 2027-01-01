//! One restricted HTTP client for the CLI and for dashboard-to-agent calls.
use crate::{
    config::{MAX_AGENTS, valid_id},
    model::{Batch, Dashboard, Selection},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Client, RequestBuilder, StatusCode, Url,
    header::{AUTHORIZATION, HeaderValue},
    redirect::Policy,
};
use serde::de::DeserializeOwned;
use std::{
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    time::Duration,
};

const MAX_HOST_BYTES: usize = 8 * 1024 * 1024;
pub const AGENT_HEADER: &str = "x-svcmon-agent";
pub const REQUEST_HEADER: &str = "x-svcmon-request";

pub fn read_private(path: &Path) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("cannot open private file {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && matches!(
                metadata.permissions().mode() & 0o7777,
                0o400 | 0o440 | 0o600 | 0o640
            ),
        "use a regular file with permissions 0400, 0440, 0600 or 0640 for {}",
        path.display()
    );
    let mut data = Vec::new();
    file.take(65537).read_to_end(&mut data)?;
    ensure!(data.len() <= 65536, "private file too large");
    Ok(data)
}

pub fn read_token(path: &Path) -> Result<String> {
    let bytes = read_private(path)?;
    let token = std::str::from_utf8(&bytes)
        .context("expected an ASCII bearer token")?
        .trim_end_matches(['\r', '\n']);
    ensure!(
        (6..=512).contains(&token.len())
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)),
        "token must contain 6 to 512 bearer token characters"
    );
    Ok(token.to_owned())
}

fn origin(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("invalid server URL")?;
    ensure!(
        url.host().is_some()
            && url.port() != Some(0)
            && url.path() == "/"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "use a server origin without a path, credentials, query or fragment"
    );
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    ensure!(
        url.scheme() == "https" || (loopback && url.scheme() == "http"),
        "HTTPS is required except for numeric loopback addresses"
    );
    Ok(url)
}

pub struct ApiClient {
    http: Client,
    url: Url,
    token: Option<HeaderValue>,
    agent: Option<String>,
}

impl ApiClient {
    pub fn new(
        raw: &str,
        token_file: Option<&Path>,
        ca_file: Option<&Path>,
        timeout: Duration,
        agent: Option<&str>,
    ) -> Result<Self> {
        let url = origin(raw)?;
        ensure!(
            agent.is_none() || token_file.is_some(),
            "a remote agent needs a token"
        );
        let token = token_file
            .map(|path| -> Result<_> {
                let mut value = HeaderValue::from_str(&format!("Bearer {}", read_token(path)?))?;
                value.set_sensitive(true);
                Ok(value)
            })
            .transpose()?;
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .timeout(timeout);
        if let Some(ca) = ca_file {
            ensure!(url.scheme() == "https", "ca_file requires HTTPS");
            let pem = fs::read(ca).context("cannot read agent CA bundle")?;
            let certificates =
                reqwest::Certificate::from_pem_bundle(&pem).context("invalid CA bundle")?;
            ensure!(!certificates.is_empty(), "empty CA bundle");
            builder = builder.tls_built_in_root_certs(false);
            for certificate in certificates {
                builder = builder.add_root_certificate(certificate);
            }
        }
        Ok(Self {
            http: builder.build()?,
            url,
            token,
            agent: agent.map(str::to_owned),
        })
    }

    pub async fn status(&self, host: Option<&str>) -> Result<Dashboard> {
        let mut url = self.url.join("/api/v1/status")?;
        if let Some(id) = host {
            ensure!(valid_id(id) || id == "@local", "Invalid host ID");
            url.path_segments_mut().expect("server origin").push(id);
        }
        let count = if self.agent.is_some() || host.is_some() {
            1
        } else {
            MAX_AGENTS + 1
        };
        self.send(self.http.get(url), StatusCode::OK, count * MAX_HOST_BYTES)
            .await
    }

    pub async fn request(&self, selection: &Selection) -> Result<Batch> {
        let request = self
            .http
            .post(self.url.join("/api/v1/checks")?)
            .header(REQUEST_HEADER, "1")
            .json(selection);
        self.send(request, StatusCode::ACCEPTED, 1024 * 1024).await
    }

    async fn send<T: DeserializeOwned>(
        &self,
        mut req: RequestBuilder,
        expected: StatusCode,
        limit: usize,
    ) -> Result<T> {
        if let Some(token) = &self.token {
            req = req.header(AUTHORIZATION, token);
        }
        if let Some(id) = &self.agent {
            req = req.header(AGENT_HEADER, id);
        }
        let mut response = req.send().await.map_err(|err| {
            anyhow::anyhow!(if err.is_timeout() {
                "Request timed out"
            } else if err.is_connect() {
                "Connection failed (check listener, network and TLS)"
            } else {
                "Could not contact server"
            })
        })?;
        let status = response.status();
        if status != expected {
            match status {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => bail!("Authorization failed"),
                StatusCode::NOT_FOUND => bail!("Unknown host or check"),
                StatusCode::CONFLICT => bail!("Unexpected agent identity or server mode"),
                _ => bail!("Unexpected HTTP status {}", status.as_u16()),
            }
        }
        ensure!(
            response.content_length().is_none_or(|n| n <= limit as u64),
            "Response too large"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.context("incomplete response")? {
            ensure!(bytes.len() + chunk.len() <= limit, "Response too large");
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).context("invalid monitor response")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_transport_and_origins() {
        for url in [
            "http://127.0.0.1:8000",
            "http://[::1]",
            "https://edge.example.org",
        ] {
            assert!(origin(url).is_ok());
        }
        for url in [
            "http://example.org",
            "http://localhost",
            "http://10.1.1.2",
            "file:///tmp/data",
            "https://x/path",
            "https://user:pwd@x",
            "https://x?q=1",
            "https://x/#section",
            "https://x:0",
        ] {
            assert!(origin(url).is_err(), "{url}");
        }
    }

    #[test]
    fn private_token_must_be_a_restricted_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        let token = "x".repeat(50);
        fs::write(&path, format!("{token}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_token(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(read_token(&path).unwrap(), token);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read_token(&link).is_err());
        for valid in ["a".repeat(6), "a".repeat(512)] {
            fs::write(&path, format!("{valid}\n")).unwrap();
            assert_eq!(read_token(&path).unwrap(), valid);
        }
        for invalid in [
            "short\n",
            "abc def",
            &format!("{token}\n{token}"),
            &"a".repeat(513),
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(read_token(&path).is_err());
        }
    }
}
