//! Wire format shared by the CLI, browser and optional agents.
//! No executable paths, authentication material or raw probe payloads are included.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Warning,
    Critical,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Queued,
    Running,
    Retrying,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub status: Status,
    pub message: String,
    pub metrics: BTreeMap<String, f64>,
    pub git: Option<Box<GitSnapshot>>,
}

impl Outcome {
    pub fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            metrics: BTreeMap::new(),
            git: None,
        }
    }
}

/// Local checkout metadata only. Paths and file contents stay on the host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSnapshot {
    pub branch: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    pub changed: usize,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicts: usize,
    pub last_edit: Option<DateTime<Utc>>,
    pub idle_seconds: Option<u64>,
    pub warn_idle_seconds: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub at: DateTime<Utc>,
    pub status: Status,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckSnapshot {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub group: String,
    pub status: Status,
    pub phase: Phase,
    pub message: String,
    pub stale: bool,
    pub checked_at: Option<DateTime<Utc>>,
    pub last_success: Option<DateTime<Utc>>,
    pub last_failure: Option<DateTime<Utc>>,
    pub status_since: Option<DateTime<Utc>>,
    pub consecutive_failures: u64,
    pub run_count: u64,
    pub duration_ms: Option<u64>,
    pub next_in_ms: Option<u64>,
    pub interval_ms: u64,
    pub timeout_ms: u64,
    pub metrics: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<Box<GitSnapshot>>,
    pub history: Vec<Sample>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Filesystem {
    pub path: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_percent: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostMetrics {
    pub uptime_s: u64,
    pub cpu_percent: Option<f64>,
    pub cores: usize,
    pub load1: f64,
    pub memory_total_bytes: u64,
    pub memory_available_bytes: u64,
    pub filesystems: Vec<Filesystem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostSnapshot {
    pub id: String,
    pub label: String,
    pub instance: String,
    pub reachable: bool,
    pub error: Option<String>,
    pub sampled_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub metrics: Option<HostMetrics>,
    pub checks: Vec<CheckSnapshot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Dashboard {
    pub version: String,
    pub now: DateTime<Utc>,
    pub hosts: Vec<HostSnapshot>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Selection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
}

// The derived struct deserializer would also accept arrays, including an
// empty array as Check All. Only an explicit object can request work.
impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        use serde::de::{Error, MapAccess, Visitor};
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Selection;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a check selection object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Selection, M::Error> {
                let mut selection = Selection::default();
                while let Some(key) = map.next_key::<String>()? {
                    let slot = match key.as_str() {
                        "host" => &mut selection.host,
                        "check" => &mut selection.check,
                        _ => return Err(M::Error::unknown_field(&key, &["host", "check"])),
                    };
                    if slot.is_some() {
                        return Err(M::Error::custom("duplicate selection key"));
                    }
                    *slot = Some(map.next_value::<String>()?);
                }
                Ok(selection)
            }
        }
        de.deserialize_map(Object)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Ticket {
    pub host: String,
    pub instance: String,
    pub check: String,
    pub run_count: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RequestError {
    pub host: String,
    pub message: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Batch {
    pub requests: Vec<Ticket>,
    pub errors: Vec<RequestError>,
}
