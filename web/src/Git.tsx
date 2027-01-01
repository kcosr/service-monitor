import { Icon } from "./Icons";
import type { GitSnapshot } from "./model";
import { ago, timestamp, uptime } from "./presentation";

function span(seconds: number) {
  return uptime(seconds).replace(/ 0[hms]$/, "");
}

function files(count: number) {
  return count + (count === 1 ? " file" : " files");
}

export function GitResult({ git, title, now }: { git: GitSnapshot; title: string; now: string }) {
  const age = git.idle_seconds;
  const activity = age !== null ? "Idle " + span(age) : git.last_edit ? "Edited " + ago(git.last_edit, now) : "";
  return (
    <span className="result git-result" title={title}>
      <span className="git-branch">
        <Icon name="branch" size={14} />
        <bdi>{git.branch ?? "Detached HEAD"}</bdi>
      </span>
      <span className="git-brief">
        {git.changed ? files(git.changed) : "Clean"}
        {!!git.conflicts && <span className="warning"> · {git.conflicts} conflicted</span>}
        {activity && " · " + activity}
        {git.ahead !== null && git.behind !== null && (
          <> · <span aria-hidden="true">↑{git.ahead} ↓{git.behind}</span>
            <span className="sr-only">{git.ahead} ahead, {git.behind} behind cached upstream</span></>
        )}
      </span>
    </span>
  );
}

function Activity({ git }: { git: GitSnapshot }) {
  const { idle_seconds: age, warn_idle_seconds: limit } = git;
  const warning = age !== null && limit !== null && age >= limit;
  return (
    <section className="git-activity">
      <h4><Icon name="clock" />Uncommitted work</h4>
      <strong className={warning ? "warning" : undefined}>
        {age === null ? "No pending edits" : "Idle for " + span(age)}
      </strong>
      {git.last_edit && (
        <p title={git.changed ? "Newest modification among changed files" : "Newest modification among tracked files"}>
          Latest file edit <time dateTime={git.last_edit}>{timestamp(git.last_edit)}</time>
        </p>
      )}
      {age !== null && !git.last_edit && <p>No file timestamp available. Using first observation.</p>}
      {age !== null && limit !== null && (
        <progress aria-label="Time idle until warning" className={warning ? "warning" : undefined}
          max={limit} value={Math.min(age, limit)} />
      )}
      <p>
        {limit === null ? "Idle warnings are off."
          : age === null ? "Warn when changes sit idle for " + span(limit) + "."
          : warning ? "Idle limit reached (" + span(limit) + "). Review pending changes."
          : "Warning in " + span(limit - age) + " if nothing changes."}
      </p>
    </section>
  );
}

export function GitDetails({ git }: { git: GitSnapshot }) {
  const compared = git.ahead !== null && git.behind !== null;
  return (
    <div className="details git-details">
      <section>
        <h4><Icon name="files" />Working tree</h4>
        <strong className={git.changed ? undefined : "ok"}>
          {git.changed ? git.changed + (git.changed === 1 ? " changed file" : " changed files") : "Clean"}
        </strong>
        <dl>
          <div><dt>Staged</dt><dd>{git.staged}</dd></div>
          <div><dt>Unstaged</dt><dd>{git.unstaged}</dd></div>
          <div><dt>Untracked</dt><dd>{git.untracked}</dd></div>
          {!!git.conflicts && <div className="warning"><dt>Conflicts</dt><dd>{git.conflicts}</dd></div>}
        </dl>
      </section>
      <Activity git={git} />
      <section>
        <h4><Icon name="branch" />Upstream · cached</h4>
        <bdi className="mono">{git.upstream ?? "No upstream configured"}</bdi>
        {compared ? (
          <p className="git-counts"><Icon name="up" size={14} />{git.ahead} ahead
            <Icon name="down" size={14} />{git.behind} behind</p>
        ) : git.upstream && <p>Comparison unavailable</p>}
        <p>HEAD <bdi className="mono">{git.head ?? "No commits"}</bdi> · <bdi>{git.branch ?? "Detached"}</bdi></p>
        <p>Local refs only. No fetch.</p>
      </section>
    </div>
  );
}
