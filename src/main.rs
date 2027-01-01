use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use service_monitor::{
    client::ApiClient,
    config::{Config, Server, valid_id},
    model::{Batch, Dashboard, HostSnapshot, Phase, Selection, Status},
    monitor::Monitor,
    server,
};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    time::{sleep, timeout},
};

#[derive(Parser)]
#[command(
    name = "svcmon",
    version,
    about = "Service Monitor • local and remote health checks"
)]
struct Cli {
    /// TOML configuration (default ./service-monitor.toml or /etc/service-monitor/service-monitor.toml)
    #[arg(short, long, global = true, env = "SVCMON_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the dashboard, scheduler and optional remote agent clients
    Serve,
    /// Run a local scheduler with a token-protected API and no dashboard
    Agent,
    /// Read current status from a running instance
    Status {
        #[command(flatten)]
        client: ClientOptions,
        /// Limit results to one host ID
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Request a fresh check by ID, or recheck everything with --all
    Check {
        /// Check ID on the selected host (defaults to the server's own host)
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        id: Option<String>,
        /// Check every configured service, optionally restricted by --host
        #[arg(long)]
        all: bool,
        /// Select a host by ID
        #[arg(long)]
        host: Option<String>,
        /// Execute local checks once in this process, without contacting the daemon
        #[arg(long, conflicts_with_all = ["host", "url", "token_file", "ca_file"])]
        local: bool,
        /// Stop waiting for the batch after this duration
        #[arg(long, default_value = "2m", value_parser = humantime::parse_duration)]
        wait: Duration,
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        client: ClientOptions,
    },
    /// Inspect configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Validate the configuration and credentials without scheduling checks or binding a port
    Validate {
        /// Validate as a standalone agent
        #[arg(long)]
        agent: bool,
    },
}

#[derive(Args)]
struct ClientOptions {
    /// Connect to this server origin instead of using the configured listener and token
    #[arg(long)]
    url: Option<String>,
    /// Read a bearer token from this private file
    #[arg(long)]
    token_file: Option<PathBuf>,
    /// Use a private PEM trust bundle
    #[arg(long)]
    ca_file: Option<PathBuf>,
}

impl ClientOptions {
    fn connect(self, path: Option<&Path>) -> Result<ApiClient> {
        let (url, token) = if let Some(url) = self.url {
            // Never send a token from the default file to an overridden destination.
            (url, self.token_file)
        } else {
            let config = path.map(Config::load).transpose()?.unwrap_or_default();
            let Server {
                listen,
                tls_cert,
                token_file,
                token_sha256_file,
                ..
            } = config.server;
            ensure!(
                !listen.ip().is_unspecified() && listen.port() != 0,
                "supply --url and an explicit --token-file for this listener"
            );
            ensure!(
                token_sha256_file.is_none() || self.token_file.is_some(),
                "the server only stores a token digest, supply --token-file with the original token"
            );
            let scheme = if tls_cert.is_some() { "https" } else { "http" };
            (
                format!("{scheme}://{listen}"),
                self.token_file
                    .or_else(|| token_file.map(|p| config.base.join(p))),
            )
        };
        ApiClient::new(
            &url,
            token.as_deref(),
            self.ca_file.as_deref(),
            Duration::from_secs(15),
            None,
        )
    }
}

enum Backend {
    Live(ApiClient),
    OneShot(Monitor),
}

impl Backend {
    async fn status(&self, host: Option<&str>) -> Result<Dashboard> {
        match self {
            Self::Live(client) => client.status(host).await,
            Self::OneShot(monitor) => Ok(monitor.status(host).await),
        }
    }

    async fn check(
        &self,
        selection: &mut Selection,
        partial: &mut Option<Dashboard>,
    ) -> Result<Dashboard> {
        if selection.check.is_some() && selection.host.is_none() {
            selection.host = Some(match self {
                Self::OneShot(monitor) => monitor.id().to_owned(),
                Self::Live(client) => client
                    .status(Some("@local"))
                    .await?
                    .hosts
                    .first()
                    .context("Missing server host")?
                    .id
                    .clone(),
            });
        }
        let batch = match self {
            Self::Live(client) => client.request(selection).await?,
            Self::OneShot(monitor) => monitor.request(selection).await?,
        };
        ensure!(
            !batch.requests.is_empty() || !batch.errors.is_empty(),
            "No checks configured for this selection"
        );
        loop {
            let mut data = self.status(selection.host.as_deref()).await?;
            if complete(&batch, &mut data)? {
                return Ok(data);
            }
            *partial = Some(data);
            sleep(Duration::from_millis(if matches!(self, Self::Live(_)) {
                500
            } else {
                40
            }))
            .await;
        }
    }
}

fn complete(batch: &Batch, data: &mut Dashboard) -> Result<bool> {
    for error in &batch.errors {
        let host = data
            .hosts
            .iter_mut()
            .find(|h| h.id == error.host)
            .context("Agent missing after recheck")?;
        host.error = Some(format!("Recheck failed: {}", error.message));
        host.checks.clear();
    }
    let mut done = true;
    for ticket in &batch.requests {
        let host = data
            .hosts
            .iter_mut()
            .find(|h| h.id == ticket.host)
            .context("Host missing after recheck")?;
        if !host.reachable {
            continue;
        }
        if host.instance != ticket.instance {
            host.error = Some("Host restarted during recheck".into());
            host.checks.clear();
            continue;
        }
        let check = host
            .checks
            .iter_mut()
            .find(|c| c.id == ticket.check)
            .context("Check missing after recheck")?;
        if check.run_count < ticket.run_count {
            // Keep only completed requested results if the caller's wait expires.
            done = false;
            check.status = Status::Unknown;
            check.message = "Still waiting for requested result".into();
            check.metrics.clear();
            check.git = None;
        }
    }
    Ok(done)
}

fn text(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

fn show(host: &HostSnapshot) {
    let state = if !host.reachable {
        "unreachable"
    } else if host.error.is_some() || host.metrics.is_none() {
        "incomplete"
    } else {
        "online"
    };
    if host.id == host.label {
        println!("{}  {state}", text(&host.id));
    } else {
        println!("{}  {state}  {}", text(&host.id), text(&host.label));
    }
    if let Some(error) = &host.error {
        println!("  {}", text(error));
    }
    if let Some(resources) = &host.metrics {
        let cpu = resources
            .cpu_percent
            .map_or_else(|| "–".to_owned(), |p| format!("{p:.1}%"));
        let used = 1.0
            - resources.memory_available_bytes as f64 / resources.memory_total_bytes.max(1) as f64;
        println!(
            "  uptime {}  cpu {cpu}  load {:.2}  memory {:.1}%",
            humantime::format_duration(Duration::from_secs(resources.uptime_s)),
            resources.load1,
            100.0 * used
        );
        for fs in &resources.filesystems {
            println!(
                "  {}  {:.1}% used  {:.1} GiB available",
                text(&fs.path),
                fs.used_percent,
                fs.available_bytes as f64 / 1073741824.0
            );
        }
    }
    for check in &host.checks {
        let status = if check.stale || !host.reachable {
            "STALE"
        } else {
            match check.status {
                Status::Ok => "OK",
                Status::Warning => "WARNING",
                Status::Critical => "CRITICAL",
                Status::Unknown => "UNKNOWN",
            }
        };
        let at = check.checked_at.map_or_else(
            || "pending".into(),
            |t| t.format("%Y-%m-%d %H:%M:%SZ").to_string(),
        );
        let phase = match check.phase {
            Phase::Idle => "",
            Phase::Queued => " [queued]",
            Phase::Running => " [running]",
            Phase::Retrying => " [retrying]",
        };
        println!(
            "  {status:<8}  {:<22}  {at}  {}{phase}",
            text(&check.id),
            text(&check.message)
        );
    }
}

fn report(mut data: Dashboard, selection: Selection, json: bool, fresh: bool) -> Result<u8> {
    if let Some(id) = selection.host {
        data.hosts.retain(|host| host.id == id || id == "@local");
    }
    ensure!(!data.hosts.is_empty(), "Unknown host");
    let (mut warning, mut critical, mut unknown) = (false, false, false);
    for host in &mut data.hosts {
        if let Some(check) = &selection.check {
            host.checks.retain(|c| &c.id == check);
            ensure!(
                !host.checks.is_empty() || host.error.is_some(),
                "Unknown check"
            );
        }
        unknown |= !host.reachable
            || (!fresh && host.metrics.is_none())
            || (host.error.is_some() && (!fresh || host.checks.is_empty()));
        for check in &host.checks {
            if check.stale || !host.reachable {
                unknown = true;
            } else {
                match check.status {
                    Status::Warning => warning = true,
                    Status::Critical => critical = true,
                    Status::Unknown => unknown = true,
                    Status::Ok => {}
                }
            }
        }
        if !json {
            show(host);
        }
    }
    if json {
        println!("{}", serde_json::to_string(&data)?);
    }
    Ok(if critical {
        2
    } else if unknown {
        3
    } else if warning {
        1
    } else {
        0
    })
}

fn default_config() -> Option<PathBuf> {
    [
        "service-monitor.toml",
        "/etc/service-monitor/service-monitor.toml",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| path.is_file())
}

async fn run(cli: Cli) -> Result<u8> {
    let path = cli.config.or_else(default_config);
    let load = || {
        Config::load(
            path.as_deref()
                .context("Provide a TOML configuration with --config")?,
        )
    };
    match cli.command {
        Command::Serve => server::run(load()?, false, false).await?,
        Command::Agent => server::run(load()?, true, false).await?,
        Command::Config {
            command: ConfigCommand::Validate { agent },
        } => server::run(load()?, agent, true).await?,
        Command::Status { client, host, json } => {
            let data = client
                .connect(path.as_deref())?
                .status(host.as_deref())
                .await?;
            return report(data, Selection { host, check: None }, json, false);
        }
        Command::Check {
            id,
            host,
            local,
            wait,
            json,
            client,
            ..
        } => {
            ensure!(
                id.as_deref().is_none_or(valid_id) && host.as_deref().is_none_or(valid_id),
                "Invalid host or check ID"
            );
            ensure!(
                !wait.is_zero() && wait <= Duration::from_secs(86400),
                "--wait must be positive and at most 24h"
            );
            let mut selection = Selection { host, check: id };
            let backend = if local {
                let config = load()?;
                let (jobs, limits) = config.prepare()?;
                Backend::OneShot(Monitor::start(config.host, jobs, limits, vec![], false))
            } else {
                Backend::Live(client.connect(path.as_deref())?)
            };
            let mut interrupt = signal(SignalKind::interrupt())?;
            let mut terminate = signal(SignalKind::terminate())?;
            let mut partial = None;
            let result = tokio::select! {
                result = timeout(wait, backend.check(&mut selection, &mut partial)) => match result {
                    Ok(done) => done,
                    Err(_) => {
                        eprintln!("svcmon: timed out waiting for checks");
                        partial.context("No results received before timeout")
                    }
                },
                _ = interrupt.recv() => Err(anyhow::anyhow!("Interrupted")),
                _ = terminate.recv() => Err(anyhow::anyhow!("Terminated")),
            };
            if let Backend::OneShot(monitor) = backend {
                monitor.shutdown().await;
            }
            return report(result?, selection, json, true);
        }
    }
    Ok(0)
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .init();
    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(8)
        .enable_all()
        .build()
        .expect("cannot start runtime");
    let result = runtime.block_on(run(cli));
    runtime.shutdown_timeout(Duration::from_secs(2));
    match result {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("svcmon: {err:#}");
            ExitCode::from(3)
        }
    }
}
