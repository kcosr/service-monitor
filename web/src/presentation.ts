import type { Check, Dashboard, Host, Status } from "./model";

export const statuses = {
  ok: "Healthy",
  warning: "Warning",
  critical: "Critical",
  unknown: "Unknown",
} as const;

const priority = { critical: 0, warning: 1, unknown: 2, ok: 3 };

export interface Row {
  host: Host;
  check: Check;
  status: Status;
}

export function checksFor(data: Dashboard, offline: boolean): Row[] {
  return data.hosts.flatMap((host) => host.checks.map((check) => ({
    host,
    check,
    status: offline || !host.reachable || check.stale || !check.checked_at
      ? "unknown" as const
      : check.status,
  }))).sort((a, b) => priority[a.status] - priority[b.status]);
}

export interface Filters {
  status: Status | "all";
  host: string;
  group: string;
  search: string;
}

export const noFilters: Filters = { status: "all", host: "", group: "", search: "" };

export function matching(rows: Row[], filters: Filters): Row[] {
  const words = filters.search.toLowerCase().split(/\s+/).filter(Boolean);
  return rows.filter(({ host, check, status }) => {
    if (filters.status !== "all" && filters.status !== status) return false;
    if (filters.host && host.id !== filters.host) return false;
    if (filters.group && check.group !== filters.group) return false;
    if (!words.length) return true;
    const text = [host.id, host.label, check.id, check.name, check.kind, check.kind.replaceAll("_", " "), check.group, check.message,
      check.git?.branch, check.git?.head, check.git?.upstream, check.git?.changed ? "dirty" : ""]
      .join(" ").toLowerCase();
    return words.every((word) => text.includes(word));
  });
}

export function uptime(seconds: number): string {
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor(seconds / 3600) % 24;
  const minutes = Math.floor(seconds / 60) % 60;
  if (days > 0) return days + "d " + hours + "h";
  if (hours > 0) return hours + "h " + minutes + "m";
  if (minutes > 0) return minutes + "m " + Math.floor(seconds % 60) + "s";
  return Math.floor(seconds) + "s";
}

export function duration(ms: number | null): string {
  if (ms === null) return "—";
  if (ms < 1000) return ms + " ms";
  if (ms < 60_000) return Number((ms / 1000).toFixed(2)) + " s";
  return uptime(ms / 1000);
}

export function latency(ms: number | null): string {
  return ms === 0 ? "<1 ms" : duration(ms);
}

export function ago(at: string | null, now: string): string {
  if (!at) return "Never";
  const seconds = Math.max(0, Math.floor((Date.parse(now) - Date.parse(at)) / 1000));
  if (seconds < 60) return seconds + "s ago";
  if (seconds < 3600) return Math.floor(seconds / 60) + "m ago";
  if (seconds < 86400) return Math.floor(seconds / 3600) + "h ago";
  return Math.floor(seconds / 86400) + "d ago";
}

export function timestamp(at: string | null): string {
  if (!at) return "Never";
  return at.slice(0, 10) + " " + at.slice(11, 19) + " UTC";
}

export function bytes(value: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  const power = Math.min(units.length - 1, Math.floor(Math.log2(Math.max(1, value)) / 10));
  return Number((value / 1024 ** power).toFixed(1)) + " " + units[power];
}

export function percent(value: number | null): string {
  return value === null ? "—" : Number(value.toFixed(1)) + "%";
}

export function metricValue(key: string, value: number): string {
  if (key === "tls_days_remaining") return Number(value.toFixed(1)) + " d";
  if (key.endsWith("_percent")) return percent(value);
  if (key.endsWith("_bytes")) return bytes(value);
  if (key.endsWith("_seconds") && value >= 0) {
    if (value >= 60) return uptime(value);
    if (value > 0 && value < 0.001) return "<1 ms";
    return Number(value.toFixed(3)) + "s";
  }
  if (key.endsWith("_ms")) return duration(value);
  return String(value);
}

export function metricName(key: string): string {
  if (key === "tls_days_remaining") return "TLS days remaining";
  if (key === "http_status") return "HTTP status";
  if (key === "age_seconds") return "Age";
  if (key === "uptime_seconds") return "Uptime";
  if (key === "free_bytes") return "Free space";
  if (key === "free_percent") return "Free";
  return key.charAt(0).toUpperCase() + key.slice(1).replaceAll("_", " ");
}
