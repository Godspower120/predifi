/**
 * Opt-in, privacy-safe request instrumentation.
 *
 * Events describe *what kind* of request happened and how it went, never its
 * contents. They deliberately omit: header values (tokens, signatures), query
 * and body values, the host, raw error messages, and any dynamic path segment
 * (addresses, ids, hashes) — those collapse to `:param`.
 */

export interface RequestInfo {
  method: string;
  /** Redacted route template, e.g. `/api/v1/users/:param/history`. */
  route: string;
  /** Query parameter names only; values are never exposed. */
  queryKeys: string[];
  /** 1 for the first try, incremented for every retry. */
  attempt: number;
}

export interface ResponseInfo extends RequestInfo {
  status: number;
  ok: boolean;
  durationMs: number;
}

export interface RetryInfo extends RequestInfo {
  reason: 'auth_refresh';
  /** Status of the attempt that is being retried. */
  previousStatus: number;
}

export interface ErrorInfo extends RequestInfo {
  durationMs: number;
  /** Class name of the raised error, e.g. `PredifiApiError`. */
  errorName: string;
  status?: number;
  /** Server-published error code, when present. */
  errorCode?: string;
  retryable?: boolean;
}

export interface PredifiInstrumentation {
  onRequest?: (info: RequestInfo) => void | Promise<void>;
  onResponse?: (info: ResponseInfo) => void | Promise<void>;
  onRetry?: (info: RetryInfo) => void | Promise<void>;
  onError?: (info: ErrorInfo) => void | Promise<void>;
  /** Monotonic millisecond clock; defaults to `performance.now()`. */
  now?: () => number;
}

const LITERAL_SEGMENT = /^[a-z][a-z0-9_-]{0,23}$/;
const HEX_BLOB = /^[a-f0-9]{16,}$/;
const QUERY_KEY = /^[A-Za-z][A-Za-z0-9_.-]{0,31}$/;

/**
 * Collapse every dynamic path segment to `:param`.
 *
 * Only short lowercase route words survive (`pools`, `leaderboard`, `v1`).
 * Stellar addresses and seeds (uppercase base32), numeric ids, JWTs, and hex
 * digests all fail that test and are replaced.
 */
export function redactPath(path: string, apiPrefix = true): string {
  const segments = path
    .split('?')[0]!
    .split('/')
    .filter((segment) => segment !== '')
    .map((segment) =>
      LITERAL_SEGMENT.test(segment) && !HEX_BLOB.test(segment) ? segment : ':param',
    );
  const prefix = apiPrefix ? ['api', 'v1'] : [];
  return `/${[...prefix, ...segments].join('/')}`;
}

export function redactQueryKeys(query: Record<string, unknown> | undefined): string[] {
  if (!query) {
    return [];
  }
  return Object.entries(query)
    .filter(([, value]) => value !== undefined && value !== null)
    .map(([key]) => (QUERY_KEY.test(key) ? key : '?'))
    .sort();
}

/** Invoke a hook so that a throwing or rejecting hook can never affect a request. */
export function safeInvoke<T>(hook: ((info: T) => void | Promise<void>) | undefined, info: T): void {
  if (!hook) {
    return;
  }
  try {
    const result = hook(info);
    if (result && typeof (result as Promise<void>).catch === 'function') {
      (result as Promise<void>).catch(() => undefined);
    }
  } catch {
    // Instrumentation is best-effort by contract.
  }
}
