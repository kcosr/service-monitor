import type { Batch, Dashboard, Selection } from "./model";

export interface Identity {
  hostname: string;
  sessions: boolean;
}

export type Access = { kind: "anonymous" } | { kind: "session" } | { kind: "bearer"; token: string };

export class Unauthorized extends Error {}

export function reason(error: unknown) {
  if (error instanceof DOMException && error.name === "TimeoutError") return "The request timed out.";
  if (error instanceof TypeError) return "Could not connect to Service Monitor.";
  return error instanceof Error ? error.message : "Unexpected error.";
}

interface Options {
  method?: "POST" | "DELETE";
  signal?: AbortSignal;
  session?: boolean;
  token?: string;
  body?: object;
}

async function api(path: string, { method, signal, session, token, body }: Options) {
  const headers = new Headers({ Accept: "application/json" });
  if (token) headers.set("Authorization", "Bearer " + token);
  if (method) headers.set("X-Svcmon-Request", "1");
  if (body) headers.set("Content-Type", "application/json");
  const timeout = AbortSignal.timeout(12_000);
  const response = await fetch("/api/v1/" + path, {
    method: method ?? "GET",
    headers,
    body: body ? JSON.stringify(body) : undefined,
    mode: "same-origin",
    redirect: "error",
    credentials: session ? "same-origin" : "omit",
    cache: "no-store",
    signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
  });
  if (response.status === 401) throw new Unauthorized();
  if (!response.ok) {
    const message = await response.json().catch(() => null);
    throw new Error(typeof message?.error === "string" ? message.error : "Server returned HTTP " + response.status);
  }
  return response;
}

export async function identity(signal: AbortSignal): Promise<Identity> {
  const response = await api("identity", { signal });
  const body = await response.json().catch(() => null);
  if (typeof body?.hostname !== "string" || !body.hostname || typeof body.sessions !== "boolean") {
    throw new Error("Could not identify this monitor.");
  }
  return body;
}

// Only the login exchange sees the token when the server supports sessions.
export async function signIn(token: string) {
  const response = await api("session", { method: "POST", session: true, token, body: { remember: true } });
  if (response.status !== 204) throw new Error("Sign-in was not confirmed.");
}

export async function signOut() {
  const response = await api("session", { method: "DELETE", session: true });
  if (response.status !== 204) throw new Error("Sign-out was not confirmed.");
}

export function request(access: Access, signal: AbortSignal): Promise<Dashboard>;
export function request(access: Access, signal: AbortSignal, selection: Selection): Promise<Batch>;
export async function request(
  access: Access,
  signal: AbortSignal,
  selection?: Selection,
): Promise<Dashboard | Batch> {
  const response = await api(selection ? "checks" : "status", {
    method: selection ? "POST" : undefined,
    session: access.kind === "session",
    token: access.kind === "bearer" ? access.token : undefined,
    body: selection,
    signal,
  });
  const body = await response.json().catch(() => null);
  if (selection ? !Array.isArray(body?.requests) || !Array.isArray(body.errors)
    : !Array.isArray(body?.hosts) || !Number.isFinite(Date.parse(body.now))) {
    throw new Error("Unexpected response from Service Monitor");
  }
  return body;
}
