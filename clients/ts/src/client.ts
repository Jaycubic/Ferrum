// SPDX-License-Identifier: Apache-2.0
import type { Page, Problem } from "./contract.ts";

export type Method = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
export type Query = Record<string, string | number | boolean | null | undefined | readonly string[]>;

/** One request, described but not sent. `T` is what the server answers. */
export interface Call<T> {
  readonly method: Method;
  readonly path: string;
  readonly query?: Query;
  readonly body?: unknown;
  /** A body that is sent as it is, such as an image or a CSV file. */
  readonly raw?: { type: string; data: Blob | ArrayBuffer | string };
  /** The answer is a file and comes as a Blob, whatever its type. */
  readonly file?: boolean;
  /** False for the few writes whose route takes no Idempotency-Key. */
  readonly keyed: boolean;
  /** Only for the type checker. */
  readonly _answer?: T;
}

export const get = <T>(path: string, query?: Query): Call<T> => ({ method: "GET", path, query, keyed: false });
export const post = <T>(path: string, body?: unknown, query?: Query): Call<T> => ({ method: "POST", path, body, query, keyed: true });
export const put = <T>(path: string, body?: unknown): Call<T> => ({ method: "PUT", path, body, keyed: true });
export const del = <T = void>(path: string): Call<T> => ({ method: "DELETE", path, keyed: false });
/** For writes that only set or compute a state, so repeating them is harmless. */
export const unkeyed = <T>(call: Call<T>): Call<T> => ({ ...call, keyed: false });
export const upload = <T>(path: string, type: string, data: Blob | ArrayBuffer | string, query?: Query): Call<T> =>
  ({ method: "POST", path, raw: { type, data }, query, keyed: true });

/** A path from parts, each escaped. */
export const at = (...parts: (string | number)[]): string => "/" + parts.map((p) => encodeURIComponent(p)).join("/");

export class ProblemError extends Error {
  override readonly name = "ProblemError";
  readonly problem: Problem;
  constructor(problem: Problem) { super(problem.detail || problem.title); this.problem = problem; }
  get status(): number { return this.problem.status; }
  get code(): string { return this.problem.code; }
  get requestId(): string { return this.problem.request_id; }
}

/** No answer arrived. The server may or may not have done the work. */
export class NetworkError extends Error {
  override readonly name = "NetworkError";
}

/** True when repeating the same action with the same key is the right next step. */
export const mayRepeat = (error: unknown): boolean =>
  error instanceof NetworkError || (error instanceof ProblemError && (error.status >= 500 || error.status === 408 || error.status === 429));

export interface Options {
  /** Empty for the same origin. */
  baseUrl?: string;
  /** An API key, for servers. Browsers use the session cookie. A function is asked before each request. */
  token?: string | (() => string | undefined);
  /** An embed token, for elements on another site. */
  embedToken?: string;
  fetch?: typeof fetch;
  retries?: number;
  sleep?: (ms: number) => Promise<void>;
  newKey?: () => string;
}
export interface SendOptions { key?: string; signal?: AbortSignal }

// randomUUID exists only on https and localhost; a shop may be tried on a plain LAN address.
const uuid = (): string => {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
};

export function urlOf(call: Call<unknown>, base = ""): string {
  const query = new URLSearchParams();
  for (const [name, value] of Object.entries(call.query ?? {})) {
    if (Array.isArray(value)) for (const one of value) query.append(name, one);
    else if (value !== undefined && value !== null && value !== "") query.append(name, String(value));
  }
  const text = query.toString();
  return base + call.path + (text ? `?${text}` : "");
}

export class Lynerrum {
  readonly #o: Required<Pick<Options, "baseUrl" | "fetch" | "retries" | "sleep" | "newKey">> & Options;

  constructor(options: Options = {}) {
    this.#o = {
      baseUrl: "", retries: 3, newKey: uuid,
      fetch: (input, init) => globalThis.fetch(input, init),
      sleep: (ms) => new Promise((done) => setTimeout(done, ms)),
      ...options,
    };
  }

  async send<T>(call: Call<T>, options: SendOptions = {}): Promise<T> {
    const headers: Record<string, string> = { Accept: "application/json" };
    const token = typeof this.#o.token === "function" ? this.#o.token() : this.#o.token;
    if (token) headers["Authorization"] = `Bearer ${token}`;
    if (this.#o.embedToken) headers["X-Lynerrum-Embed"] = this.#o.embedToken;
    // One key for every attempt below: that is what makes a retry safe.
    if (call.keyed) headers["Idempotency-Key"] = options.key ?? this.#o.newKey();
    let body: BodyInit | undefined;
    if (call.raw) { headers["Content-Type"] = call.raw.type; body = call.raw.data; }
    else if (call.body !== undefined) { headers["Content-Type"] = "application/json"; body = JSON.stringify(call.body); }

    const init: RequestInit = { method: call.method, headers, body, signal: options.signal, credentials: this.#o.embedToken ? "include" : "same-origin" };
    const url = urlOf(call, this.#o.baseUrl);
    for (let attempt = 0; ; attempt++) {
      let response: Response;
      try {
        response = await this.#o.fetch(url, init);
      } catch (cause) {
        if (options.signal?.aborted) throw cause;
        if (attempt < this.#o.retries && call.method === "GET") { await this.#o.sleep(250 * 2 ** attempt); continue; }
        throw new NetworkError("No answer from the server.", { cause });
      }
      if (response.status === 503 && attempt < this.#o.retries) {
        await this.#o.sleep(retryAfter(response.headers.get("Retry-After"), attempt));
        options.signal?.throwIfAborted();
        continue;
      }
      return await read<T>(response, call.file === true);
    }
  }

  /** Wraps a call so that repeating it after a lost answer uses the same key, and a
      new or changed action gets a new one. */
  action<A extends unknown[], T>(make: (...args: A) => Call<T>): (...args: A) => Promise<T> {
    let pending: { print: string; key: string } | null = null;
    return async (...args) => {
      const call = make(...args);
      const print = JSON.stringify([call.method, call.path, call.query, call.body]);
      // A file cannot be compared cheaply, so it never shares a key.
      if (!pending || pending.print !== print || call.raw) pending = { print, key: this.#o.newKey() };
      const mine = pending;
      try {
        const answer = await this.send(call, { key: mine.key });
        if (pending === mine) pending = null;
        return answer;
      } catch (error) {
        if (pending === mine && !mayRepeat(error)) pending = null;
        throw error;
      }
    };
  }
}

/** Seconds or an HTTP date, limited to 10 seconds, so a person is never left waiting. */
function retryAfter(header: string | null, attempt: number): number {
  const seconds = Number(header);
  if (header !== null && header.trim() !== "") {
    if (Number.isFinite(seconds)) return Math.min(Math.max(seconds, 0), 10) * 1000;
    const until = Date.parse(header) - Date.now();
    if (Number.isFinite(until)) return Math.min(Math.max(until, 0), 10_000);
  }
  return Math.min(250 * 2 ** attempt, 10_000);
}

/** `application/problem+json` too, but not `application/x-ndjson`, which is many documents. */
const JSON_TYPE = /^application\/(?:[\w.-]+\+)?json\b/i;
async function read<T>(response: Response, file: boolean): Promise<T> {
  const json = JSON_TYPE.test(response.headers.get("Content-Type") ?? "");
  if (response.ok) {
    if (response.status === 204) return undefined as T;
    if (file) {
      try { return (await response.blob()) as T; } catch (cause) { throw new NetworkError("The file did not arrive in full.", { cause }); }
    }
    if (json) {
      try { return (await response.json()) as T; } catch (cause) { throw new NetworkError("The answer did not arrive in full.", { cause }); }
    }
    return (await response.text()) as T;
  }
  let problem: Partial<Problem> = {};
  if (json) problem = await response.json().catch(() => ({})) as Partial<Problem>;
  throw new ProblemError({
    title: response.statusText || "Request refused", code: "unknown",
    detail: "The server gave no reason.", request_id: response.headers.get("X-Request-Id") ?? "",
    ...problem, status: response.status,
  });
}

/** The contract leaves some short lists open: they may arrive whole or as one page. */
export type List<T> = readonly T[] | Page<T>;
export const itemsOf = <T>(list: List<T>): readonly T[] => ("items" in list ? list.items : list);

/** Every item of a list, page after page. */
export async function* pages<T>(lynerrum: Lynerrum, call: Call<Page<T>>, signal?: AbortSignal): AsyncGenerator<T> {
  let after: string | null | undefined;
  do {
    const page: Page<T> = await lynerrum.send({ ...call, query: { ...call.query, after } }, { signal });
    yield* page.items;
    after = page.next;
  } while (after);
}
