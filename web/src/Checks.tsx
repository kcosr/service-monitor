import { useId, useState } from "react";
import { GitDetails, GitResult } from "./Git";
import { Icon } from "./Icons";
import { HostText } from "./Hosts";
import type { Check, Sample, Selection } from "./model";
import {
  ago, duration, latency, metricName, metricValue, statuses, timestamp,
  type Row,
} from "./presentation";

function Sparkline({ history }: { history: Sample[] }) {
  if (history.length < 2) return null;
  const samples = history.slice(-36).map((sample) => sample.duration_ms);
  const peak = Math.max(...samples);
  const points = samples.map((value, index) =>
    (2 + 64 * index / (samples.length - 1)).toFixed(1) + "," + (21 - 18 * value / Math.max(1, peak)).toFixed(1));
  return (
    <svg className="sparkline" width="68" height="24" viewBox="0 0 68 24" aria-hidden="true">
      <title>{samples.length + " recent runs, peak " + latency(peak)}</title>
      <polyline points={points.join(" ")} fill="none" stroke="currentColor"
        strokeWidth="1.6" strokeLinejoin="round" strokeLinecap="round" />
    </svg>
  );
}

function History({ samples }: { samples: Sample[] }) {
  if (!samples.length) return <p>No samples retained.</p>;
  return (
    // The bounded history needs keyboard scrolling when its rows overflow.
    // oxlint-disable-next-line jsx-a11y/no-noninteractive-tabindex
    <div className="history" tabIndex={samples.length > 5 ? 0 : undefined}>
      <table>
        <caption className="sr-only">Recent results, newest first</caption>
        <thead><tr><th>Sample · UTC</th><th>Status</th><th>Latency</th></tr></thead>
        <tbody>
          {[...samples].reverse().map(({ at, status, duration_ms }, index) => (
            <tr key={at + index}>
              <td><time dateTime={at} title={timestamp(at)}>{at.slice(5, 10)} {at.slice(11, 19)}</time></td>
              <td className={status}>{statuses[status]}</td>
              <td className="mono">{latency(duration_ms)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function CheckDetails({ check, offline }: { check: Check; offline: boolean }) {
  const measurements = Object.entries(check.metrics);
  const git = !offline && !check.stale && check.checked_at && check.git;
  const details = (
    <div className="details">
      {!git && <p className="full-result">{check.message || "No result yet."}</p>}
      <section>
        <h4>Last result</h4>
        <dl>
          <div><dt>Checked</dt><dd>{timestamp(check.checked_at)}</dd></div>
          <div><dt>Status since</dt><dd>{timestamp(check.status_since)}</dd></div>
          <div><dt>Last success</dt><dd>{timestamp(check.last_success)}</dd></div>
          <div><dt>Last failure</dt><dd>{timestamp(check.last_failure)}</dd></div>
          <div><dt>Consecutive failures</dt><dd>{check.consecutive_failures}</dd></div>
        </dl>
      </section>
      <section>
        <h4>Schedule</h4>
        <dl>
          <div><dt>Check ID</dt><dd>{check.id}</dd></div>
          <div><dt>Interval</dt><dd>{duration(check.interval_ms)}</dd></div>
          <div><dt>Timeout</dt><dd>{duration(check.timeout_ms)}</dd></div>
          <div><dt>Next in</dt><dd>{offline ? "—" : duration(check.next_in_ms)}</dd></div>
          <div><dt>Runs</dt><dd>{check.run_count}</dd></div>
        </dl>
      </section>
      <section>
        <h4>Recent results</h4>
        <History samples={check.history} />
      </section>
      {measurements.length > 0 && (
        <dl className="measurements">
          {measurements.map(([key, value]) => (
            <div key={key}><dt title={key}>{metricName(key)}</dt><dd>{metricValue(key, value)}</dd></div>
          ))}
        </dl>
      )}
    </div>
  );
  return git ? (
    <>
      <GitDetails git={git} />
      <details className="git-history">
        <summary>Schedule and recent results</summary>
        {details}
      </details>
    </>
  ) : details;
}

interface CheckProps {
  row: Row;
  now: string;
  disabled: boolean;
  pending: boolean;
  offline: boolean;
  recheck: (selection: Selection) => void;
}

export function CheckRow({ row, now, disabled, pending, offline, recheck }: CheckProps) {
  const [expanded, setExpanded] = useState(false);
  const detailId = useId();
  const { check, host, status } = row;
  const label = "Recheck " + check.name + " on " + host.label;
  const phase = offline || !host.reachable ? "idle"
    : check.phase === "idle" && pending ? "queued" : check.phase;
  const result = offline ? "Disconnected" : !host.reachable ? "Host unreachable"
    : check.stale ? "Stale result" : check.message || "Awaiting first result";
  const git = !offline && host.reachable && !check.stale && check.checked_at && check.git;
  return (
    <li className={expanded ? "expanded" : undefined}>
      <div className="row">
        <button type="button" className="sample-line" aria-expanded={expanded} aria-controls={detailId}
          onClick={() => setExpanded(!expanded)}>
          <span className="arrow"><Icon name="expand" /></span>
          <span className="name">
            <strong>{check.name}</strong>
            <span className="meta"><span className="kind">{check.kind.replaceAll("_", " ")}</span>{check.group && " · " + check.group}</span>
          </span>
          <span className="check-host">
            <span className={"pill " + status}><Icon name={status} size={15} />{statuses[status]}</span>
            <span className="host-name"><HostText name={host.label} /></span>
          </span>
          {git ? <GitResult git={git} title={result} now={now} /> : <span className="result" title={result}>{result}</span>}
          <span className="latency mono">
            <Sparkline history={check.history} />
            <span><span className="sr-only">Latency </span>{latency(check.duration_ms)}</span>
          </span>
          <span className="when" title={timestamp(check.checked_at)}>
            {offline && check.checked_at ? check.checked_at.slice(11, 19)
              : phase === "idle" ? ago(check.checked_at, now) : <span className="phase">{phase}</span>}
          </span>
        </button>
        <button type="button" className="icon-button" title={label} aria-label={label}
          disabled={disabled || !host.reachable || phase !== "idle"}
          onClick={() => recheck({ host: host.id, check: check.id })}>
          <Icon name="check" spin={phase !== "idle"} />
        </button>
      </div>
      <div id={detailId} hidden={!expanded}>
        {expanded && <CheckDetails check={check} offline={offline || !host.reachable} />}
      </div>
    </li>
  );
}
