import { useCallback, useEffect, useState, type ReactNode } from "react";
import { Brand, Icon } from "./Icons";
import { HostText } from "./Hosts";
import { identity, reason, signIn, signOut, Unauthorized, type Access, type Identity } from "./api";

export function Hostname({ name }: { name: string }) {
  return (
    <span className="hostname">
      <Icon name="server" size={16} />
      <span><HostText name={name} /></span>
    </span>
  );
}

export function Login({ server, initialError, open }: {
  server: Identity;
  initialError: string;
  open: (access: Access) => void;
}) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState(initialError);

  async function submit(form: HTMLFormElement) {
    if (pending) return;
    const input = form.querySelector<HTMLInputElement>("#token")!;
    const token = input.value.trim();
    input.value = "";
    if (!token) return setError("Enter an access token.");
    if (!server.sessions) return open({ kind: "bearer", token });

    setPending(true);
    setError("");
    try {
      await signIn(token);
      open({ kind: "session" });
    } catch (err) {
      setPending(false);
      setError(err instanceof Unauthorized ? "Access denied. Check your token and try again." : reason(err));
    }
  }

  return (
    <main className="signin panel">
      <Brand />
      <Hostname name={server.hostname} />
      <form autoComplete="off" onSubmit={(event) => {
        event.preventDefault();
        void submit(event.currentTarget);
      }}>
        <label htmlFor="token">Access token</label>
        <input id="token" type="password" required autoComplete="off" autoCapitalize="none"
          spellCheck={false} disabled={pending} />
        {error && <p role="alert" className="critical">{error}</p>}
        <p>{server.sessions
          ? "On shared devices, sign out when you’re done."
          : "The token stays in memory until you sign out or reload this page."}</p>
        <button type="submit" disabled={pending} className="primary">{pending ? "Signing in…" : "Sign in"}</button>
      </form>
    </main>
  );
}

export interface MonitorProps {
  hostname: string;
  access: Access;
  unauthorized: (connected: boolean) => void;
  logout: () => void;
}

export function Session({ children }: { children: (props: MonitorProps) => ReactNode }) {
  const [server, setServer] = useState<Identity>();
  const [access, setAccess] = useState<Access | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [closing, setClosing] = useState<"pending" | "failed">();

  useEffect(() => {
    const controller = new AbortController();
    let timer: number;
    const retry = () => setAttempt((count) => count + 1);
    identity(controller.signal).then((info) => {
      if (controller.signal.aborted) return;
      document.title = info.hostname + " · Service Monitor";
      setError("");
      setServer(info);
      setAccess({ kind: info.sessions ? "session" : "anonymous" });
    }).catch(() => {
      if (controller.signal.aborted) return;
      setError("Could not identify this monitor. Retrying automatically.");
      timer = window.setTimeout(retry, Math.min(30_000, 5000 * 2 ** attempt));
    });
    return () => {
      controller.abort();
      window.clearTimeout(timer);
    };
  }, [attempt]);

  const unauthorized = useCallback((connected: boolean) => {
    if (connected) setError("Your session expired. Sign in again.");
    else if (access?.kind === "bearer") setError("Access denied. Check your token and try again.");
    setAccess(null);
  }, [access]);

  async function logout() {
    // Stop polling and remove private data immediately, even if revocation fails.
    setAccess(null);
    setError("");
    if (!server?.sessions) return;
    setClosing("pending");
    try {
      await signOut();
      setClosing(undefined);
    } catch {
      setClosing("failed");
    }
  }

  if (!server || closing) {
    const failed = closing === "failed";
    return (
      <main className="signin panel">
        <Brand />
        {server && <Hostname name={server.hostname} />}
        {failed || error ? (
          <>
            <p role="alert">{failed ? "Could not confirm sign-out. Your session may still be active." : error}</p>
            <button type="button" className="primary"
              onClick={failed ? logout : () => setAttempt(attempt + 1)}>
              {failed ? "Retry sign out" : "Retry now"}
            </button>
          </>
        ) : <output>{closing ? "Signing out…" : "Connecting…"}</output>}
      </main>
    );
  }

  if (!access) {
    return <Login server={server} initialError={error} open={(next) => {
      // A successful exchange may still be followed by a 401 if cookies are disabled.
      setError(next.kind === "session" ? "Session unavailable. Allow cookies for this site and sign in again." : "");
      setAccess(next);
    }} />;
  }

  return children({ hostname: server.hostname, access, unauthorized, logout });
}
