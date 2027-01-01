import { Fragment } from "react";
import { Icon } from "./Icons";
import type { Host, Selection } from "./model";
import { bytes, percent, statuses, timestamp, uptime, type Row } from "./presentation";

type Metrics = NonNullable<Host["metrics"]>;

// Give DNS labels natural wrap points without changing the copyable name.
export function HostText({ name }: { name: string }) {
  return name.split(".").map((part, index) =>
    <Fragment key={index}>{index > 0 && <>.<wbr /></>}{part}</Fragment>);
}

function Disk({ fs }: { fs: Metrics["filesystems"][number] }) {
  return (
    <div className={fs.path.length > 7 ? "disk long-path" : "disk"}>
      <span className="path"><Icon name="disk" /><span>{fs.path}</span></span>
      <meter max="100" value={fs.used_percent} aria-label={fs.path + " used"} />
      <span className="mono">{percent(fs.used_percent)}<span className="used"> used</span></span>
      <span className="free" title={bytes(fs.total_bytes) + " total"}>{bytes(fs.available_bytes)} free</span>
    </div>
  );
}

function Resources({ metrics }: { metrics: Metrics }) {
  const { filesystems, memory_total_bytes: total, memory_available_bytes: available } = metrics;
  const used = total > 0 ? 100 * (1 - available / total) : null;
  const disks = filesystems.map((fs) => <Disk key={fs.path} fs={fs} />);
  // A single hidden disk would occupy the same space as the disclosure.
  const visibleDisks = disks.length === 4 ? 4 : 3;
  return (
    <>
      <dl className="resources">
        <div><dt>Uptime</dt><dd>{uptime(metrics.uptime_s)}</dd></div>
        <div><dt>CPU</dt><dd>{percent(metrics.cpu_percent)}</dd></div>
        <div><dt>Load · 1m</dt><dd title={metrics.cores + " logical CPUs"}>{metrics.load1.toFixed(2)}</dd></div>
        <div><dt>Memory</dt><dd title={bytes(available) + " available of " + bytes(total)}>{percent(used)}</dd></div>
      </dl>
      {disks.length > 0 && (
        <div className="disks">
          {disks.slice(0, visibleDisks)}
          {disks.length > visibleDisks && (
            <details>
              <summary>Additional filesystems ({disks.length - visibleDisks})</summary>
              {disks.slice(visibleDisks)}
            </details>
          )}
        </div>
      )}
    </>
  );
}

export function HostCard({ host, rows, offline, disabled, recheck }: {
  host: Host;
  rows: Row[];
  offline: boolean;
  disabled: boolean;
  recheck: (selection: Selection) => void;
}) {
  const online = host.reachable && !offline;
  // Rows are in severity order. Reachability alone cannot imply healthy checks.
  const worstCheck = online ? rows[0]?.status ?? "unknown" : "unknown";
  const incomplete = (!!host.error || !host.metrics) && (worstCheck === "ok" || worstCheck === "unknown");
  const worst = incomplete ? "unknown" : worstCheck;
  const count = rows.filter(({ status }) => status === worst).length;
  const state = offline ? "Disconnected" : !online ? "Unreachable" : incomplete ? "Incomplete" : !rows.length ? "No checks"
    : worst === "ok" ? "Healthy" : count + " " + statuses[worst].toLowerCase();
  const label = "Recheck host " + host.label;
  return (
    <article className="host panel">
      <div className={host.label.length > 20 ? "host-heading long" : "host-heading"}>
        <Icon name="server" size={19} />
        <h3 title={host.id}><HostText name={host.label} /></h3>
        <span className={"host-state " + worst}>
          <Icon name={worst} size={15} />{state}
        </span>
        <button type="button" className="icon-button" aria-label={label} title={label}
          disabled={!online || disabled || !rows.length} onClick={() => recheck({ host: host.id })}>
          <Icon name="check" />
        </button>
      </div>
      {host.error && <p className="host-error">{host.error}</p>}
      {online && host.metrics
        ? <Resources metrics={host.metrics} />
        : <p className="no-metrics">{host.sampled_at
          ? "Last sample " + timestamp(host.sampled_at)
          : "Host metrics unavailable"}</p>}
    </article>
  );
}
