// Public JSON fields from src/model.rs. Timestamps are UTC ISO 8601 strings.
export type Status = "ok" | "warning" | "critical" | "unknown";
export type Phase = "idle" | "queued" | "running" | "retrying";

export interface Sample {
  at: string;
  status: Status;
  duration_ms: number;
}

export interface GitSnapshot {
  branch: string | null;
  head: string | null;
  upstream: string | null;
  ahead: number | null;
  behind: number | null;
  changed: number;
  staged: number;
  unstaged: number;
  untracked: number;
  conflicts: number;
  last_edit: string | null;
  idle_seconds: number | null;
  warn_idle_seconds: number | null;
}

export interface Check {
  id: string;
  name: string;
  kind: string;
  group: string;
  status: Status;
  phase: Phase;
  message: string;
  stale: boolean;
  checked_at: string | null;
  last_success: string | null;
  last_failure: string | null;
  status_since: string | null;
  consecutive_failures: number;
  run_count: number;
  duration_ms: number | null;
  next_in_ms: number | null;
  interval_ms: number;
  timeout_ms: number;
  metrics: Record<string, number>;
  git?: GitSnapshot;
  history: Sample[];
}

export interface Host {
  id: string;
  label: string;
  instance: string;
  reachable: boolean;
  error: string | null;
  sampled_at: string | null;
  started_at: string | null;
  metrics: {
    uptime_s: number;
    cpu_percent: number | null;
    cores: number;
    load1: number;
    memory_total_bytes: number;
    memory_available_bytes: number;
    filesystems: {
      path: string;
      total_bytes: number;
      available_bytes: number;
      used_percent: number;
    }[];
  } | null;
  checks: Check[];
}

export interface Dashboard {
  version: string;
  now: string;
  hosts: Host[];
}

export interface Selection {
  host?: string;
  check?: string;
}

interface Ticket {
  host: string;
  instance: string;
  check: string;
  run_count: number;
}

export interface Batch {
  requests: Ticket[];
  errors: { host: string; message: string }[];
}

// A check ID is unique within a host. Neither ID can contain a slash.
export function checkKey(host: string, check: string) {
  return host + "/" + check;
}
