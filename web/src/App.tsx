import { useEffect, useRef, useState } from "react";
import { Brand, Icon } from "./Icons";
import { Hostname, Session, type MonitorProps } from "./Session";
import { CheckRow } from "./Checks";
import { HostCard } from "./Hosts";
import { checkKey, type Dashboard } from "./model";
import {
  checksFor, matching, noFilters, statuses, timestamp,
  type Filters, type Row,
} from "./presentation";
import { useMonitor } from "./useMonitor";

const totals = { all: "All checks", ...statuses };

function Summary({ rows, selected, select }: {
  rows: Row[];
  selected: Filters["status"];
  select: (status: Filters["status"]) => void;
}) {
  const counts = { all: rows.length, ok: 0, warning: 0, critical: 0, unknown: 0 };
  for (const row of rows) counts[row.status]++;
  return (
    <fieldset className="summary panel">
      <legend className="sr-only">Filter by status</legend>
      {(Object.keys(totals) as Filters["status"][]).map((key) => (
        <button type="button" key={key} aria-pressed={selected === key}
          onClick={() => select(selected === key ? "all" : key)}>
          <span className={key}><Icon name={key} size={20} /></span>
          <span>{totals[key]}</span>
          <strong>{counts[key]}</strong>
        </button>
      ))}
    </fieldset>
  );
}

interface OverviewProps {
  data: Dashboard;
  rows: Row[];
  offline: boolean;
  monitor: ReturnType<typeof useMonitor>;
}

function Overview({ data, rows, offline, monitor }: OverviewProps) {
  const [filters, setFilters] = useState(noFilters);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const { busy, recheck, tracking } = monitor;
  const disabled = offline || busy;
  const visible = matching(rows, filters);
  const groups = [...new Set(rows.map(({ check }) => check.group).filter(Boolean))].sort();
  const filtered = filters.host || filters.group || filters.search || filters.status !== "all";
  function update(change: Partial<Filters>) {
    // A sticky search field may be many screens below the first result.
    const checks = document.getElementById("checks");
    if (checks && checks.getBoundingClientRect().top < 0) checks.scrollIntoView();
    setFilters({ ...filters, ...change });
  }
  const filterCount = [filters.host, filters.group, filters.status !== "all"].filter(Boolean).length;
  function selectStatus(status: Filters["status"]) {
    update({ status });
    if (window.matchMedia("(max-width: 925px)").matches) {
      document.getElementById("checks")?.scrollIntoView();
    }
  }

  return (
    <>
      <Summary rows={rows} selected={filters.status} select={selectStatus} />
      <section aria-label="Hosts" className="hosts">
        {data.hosts.map((host) => (
          <HostCard key={host.id} host={host} rows={rows.filter((row) => row.host === host)}
            offline={offline} disabled={disabled} recheck={recheck} />
        ))}
      </section>
      <section id="checks" aria-labelledby="checks-title" className="checks panel">
        <div className="toolbar">
          <h2 id="checks-title">Checks</h2>
          <span className="count" aria-live="polite">{filtered ? visible.length + " of " : ""}{rows.length}</span>
          {filtered && <button className="link clear" type="button" onClick={() => update(noFilters)}>Clear filters</button>}
          <div className="filters">
            <label className="search">
              <Icon name="search" size={18} />
              <input type="search" aria-label="Search checks" placeholder={filtered ? "Search checks" : "Search " + rows.length + " checks"}
                value={filters.search} onChange={(event) => update({ search: event.target.value })} />
            </label>
            <button type="button" className="filter-toggle" aria-expanded={filtersOpen}
              aria-controls="selectors" onClick={() => setFiltersOpen(!filtersOpen)}>
              <Icon name="filters" />Filters{filterCount > 0 ? " (" + filterCount + ")" : ""}
            </button>
            <div id="selectors" className={filtersOpen ? "selectors open" : "selectors"}>
              <select className="status-filter" aria-label="Filter by status" value={filters.status}
                onChange={(event) => update({ status: event.target.value as Filters["status"] })}>
                <option value="all">All states</option>
                {Object.entries(statuses).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
              </select>
              {(data.hosts.length > 1 || filters.host) && (
                <select aria-label="Filter by host" value={filters.host}
                  onChange={(event) => update({ host: event.target.value })}>
                  <option value="">All hosts</option>
                  {data.hosts.map((host) => <option key={host.id} value={host.id}>{host.label}</option>)}
                </select>
              )}
              {(groups.length > 1 || filters.group) && (
                <select aria-label="Filter by group" value={filters.group}
                  onChange={(event) => update({ group: event.target.value })}>
                  <option value="">All groups</option>
                  {groups.map((group) => <option key={group}>{group}</option>)}
                </select>
              )}
            </div>
          </div>
        </div>
        {visible.length > 0 ? (
          <>
            <div className="sample-line columns" aria-hidden="true">
              <span /><span>Check</span><span>Status</span><span>Host</span><span>Result</span>
              <span>Latency</span><span>Last run</span>
            </div>
            <ul>
              {visible.map((row) => (
                <CheckRow key={checkKey(row.host.id, row.check.id)} row={row}
                  now={data.now} disabled={disabled} offline={offline} recheck={recheck}
                  pending={!!tracking?.pending.has(checkKey(row.host.id, row.check.id))} />
              ))}
            </ul>
          </>
        ) : (
          <output className="empty">
            {rows.length ? "No checks match the current filters."
              : data.hosts.some((host) => !host.reachable) || offline ? "No checks available."
              : "No checks configured."}
          </output>
        )}
      </section>
      <footer>
        <span>Service Monitor {data.version}</span>
        <span>Times in UTC · Refreshes every 5 seconds</span>
      </footer>
    </>
  );
}

function Monitor({ hostname, access, unauthorized, logout }: MonitorProps) {
  const header = useRef<HTMLElement>(null);
  // Keep the search bar below the live header even when a long hostname
  // wraps, the device rotates, or the operator increases text size.
  useEffect(() => {
    const bar = header.current!;
    const observer = new ResizeObserver(() => {
      document.documentElement.style.setProperty("--bar-height", bar.offsetHeight + "px");
    });
    observer.observe(bar);
    return () => {
      observer.disconnect();
      document.documentElement.style.removeProperty("--bar-height");
    };
  }, []);
  const monitor = useMonitor(access, unauthorized);
  const { data, failure, tracking, busy, recheck, notice } = monitor;
  const offline = !!failure;
  const rows = data ? checksFor(data, offline) : [];
  const canCheck = !offline && !busy && rows.some(({ host }) => host.reachable);
  const progress = tracking ? "Checking " + tracking.complete + "/" + tracking.total : busy ? "Queuing…" : "";
  return (
    <>
      <header ref={header}>
        <div className="wrap topbar">
          <a href="#overview" className="brand" aria-label="Back to overview"><Brand /></a>
          <div className="identity">
            <Hostname name={hostname} />
            <div className="connection">
              {offline ? "Disconnected" : notice && !notice.error ? notice.message : data
                ? <time dateTime={data.now} title={timestamp(data.now)}><span>Updated </span>{timestamp(data.now).slice(11)}</time>
                : "Connecting…"}
            </div>
          </div>
          <output className="sr-only">{progress || (!notice?.error && notice?.message)}</output>
          <button type="button" className="primary" disabled={!canCheck}
            onClick={() => recheck({})}>
            <Icon name="check" spin={busy} size={17} />
            {tracking ? <span><span className="checking">Checking </span>{tracking.complete}/{tracking.total}</span>
              : progress || "Check all"}
          </button>
          {access.kind !== "anonymous" && (
            <button type="button" className="icon-button" title="Sign out" aria-label="Sign out" onClick={logout}>
              <Icon name="exit" size={18} />
            </button>
          )}
        </div>
      </header>
      <main className="wrap" id="overview">
        {offline && (
          <div className="notice" role="alert">
            <Icon name="warning" size={19} />
            <span>{failure} {data && "Last update " + timestamp(data.now) + "."} Retrying automatically.</span>
            <button type="button" className="link" onClick={monitor.retry}>Retry now</button>
          </div>
        )}
        {notice?.error && (
          <div className="notice" role="alert">
            <Icon name="warning" size={19} />
            <span>{notice.message}</span>
            <button type="button" className="icon-button" aria-label="Dismiss" onClick={monitor.dismiss}>
              <Icon name="close" />
            </button>
          </div>
        )}
        {data ? <Overview data={data} rows={rows} offline={offline} monitor={monitor} />
          : !offline && <p className="empty">Loading current status…</p>}
      </main>
    </>
  );
}

export function App() {
  return <Session>{(props) => <Monitor {...props} />}</Session>;
}
