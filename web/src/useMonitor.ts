import { useEffect, useRef, useState } from "react";
import { checkKey, type Batch, type Dashboard, type Selection } from "./model";
import { Unauthorized, reason, request, type Access } from "./api";

export function progress(batch: Batch, data: Dashboard) {
  let complete = 0;
  const cancelled = new Set<string>();
  const pending = new Set<string>();
  for (const ticket of batch.requests) {
    const host = data.hosts.find((item) => item.id === ticket.host);
    const check = host?.checks.find((item) => item.id === ticket.check);
    if (!host?.reachable || host.instance !== ticket.instance || !check) {
      cancelled.add(ticket.host);
    } else if (check.run_count >= ticket.run_count) {
      complete++;
    } else {
      pending.add(checkKey(ticket.host, ticket.check));
    }
  }
  return { complete, pending, cancelled: [...cancelled] };
}

type Active = { batch: Batch; started: number };
type Tracking = { complete: number; total: number; pending: Set<string> };
type Notice = { error: boolean; message: string };

export function useMonitor(access: Access, unauthorized: (connected: boolean) => void) {
  const [data, setData] = useState<Dashboard>();
  const [failure, setFailure] = useState("");
  const [notice, setNotice] = useState<Notice>();
  const [submitting, setSubmitting] = useState(false);
  const [tracking, setTracking] = useState<Tracking>();
  const batchRef = useRef<Active | null>(null);
  const refresh = useRef<(() => void) | null>(null);
  const post = useRef<AbortController | null>(null);

  useEffect(() => () => post.current?.abort(), []);

  useEffect(() => {
    if (!notice || notice.error) return;
    const timeout = window.setTimeout(() => setNotice(undefined), 5000);
    return () => window.clearTimeout(timeout);
  }, [notice]);

  useEffect(() => {
    const controller = new AbortController();
    let timer: number;
    let reading = false;
    let errors = 0;
    let lastRead = 0;

    // One loop owns all status reads. A manual batch submitted during a slow
    // GET joins that loop and waits for the next snapshot to check tickets.
    async function poll() {
      if (document.hidden || reading || controller.signal.aborted) return;
      window.clearTimeout(timer);
      reading = true;
      const active = batchRef.current;
      if (lastRead && Date.now() - lastRead > 15_000) {
        setFailure("Waiting for a fresh status update.");
      }

      try {
        const next = await request(access, controller.signal);
        if (controller.signal.aborted) return;
        lastRead = Date.now();
        errors = 0;
        setFailure("");
        setData(next);

        if (active) {
          const { complete, pending, cancelled } = progress(active.batch, next);
          const expired = Date.now() - active.started > 300_000;
          if (pending.size === 0 || expired) {
            const issues = active.batch.errors.map(({ host, message }) => host + ": " + message);
            if (cancelled.length) issues.push("Host unavailable or restarted: " + cancelled.join(", "));
            if (pending.size) issues.push("Still waiting after five minutes. Checks may be running.");
            batchRef.current = null;
            setTracking(undefined);
            setNotice({
              error: issues.length > 0,
              message: issues.join(" · ") || (complete === 1 ? "Check complete" : complete + " checks complete"),
            });
          } else setTracking({ complete, pending, total: active.batch.requests.length });
        }
      } catch (error) {
        if (controller.signal.aborted) return;
        if (error instanceof Unauthorized) return unauthorized(!!lastRead);
        setFailure(reason(error));
        errors++;
      } finally {
        reading = false;
      }
      const delay = errors ? Math.min(30_000, 5000 * 2 ** (errors - 1))
        : !batchRef.current ? 5000 : active ? 1000 : 0;
      if (!document.hidden) timer = window.setTimeout(poll, delay);
    }

    function reconnect() { void poll(); }
    function disconnected() { setFailure("Browser is offline."); }
    refresh.current = reconnect;
    reconnect();
    document.addEventListener("visibilitychange", reconnect);
    window.addEventListener("online", reconnect);
    window.addEventListener("offline", disconnected);
    return () => {
      refresh.current = null;
      window.clearTimeout(timer);
      controller.abort();
      document.removeEventListener("visibilitychange", reconnect);
      window.removeEventListener("online", reconnect);
      window.removeEventListener("offline", disconnected);
    };
  }, [access, unauthorized]);

  async function recheck(selection: Selection) {
    if (post.current || batchRef.current || failure) return;
    const controller = new AbortController();
    post.current = controller;
    setSubmitting(true);
    setNotice(undefined);
    try {
      const batch = await request(access, controller.signal, selection);
      if (controller.signal.aborted) return;
      if (batch.requests.length) {
        const pending = new Set(batch.requests.map(({ host, check }) => checkKey(host, check)));
        batchRef.current = { batch, started: Date.now() };
        setTracking({ complete: 0, total: batch.requests.length, pending });
        refresh.current?.();
        if (!batch.errors.length) return;
      }
      const message = batch.errors.map(({ host, message }) => host + ": " + message).join(" · ");
      setNotice({ error: true, message: message || "No checks were queued." });
    } catch (error) {
      if (controller.signal.aborted) return;
      if (error instanceof Unauthorized) return unauthorized(true);
      setNotice({ error: true, message: "Could not confirm the request. " + reason(error) });
    } finally {
      post.current = null;
      setSubmitting(false);
    }
  }

  return {
    data, failure, notice, recheck,
    busy: submitting || !!tracking,
    tracking,
    retry: () => refresh.current?.(),
    dismiss: () => setNotice(undefined),
  };
}
