import { AuthSession, type PredifiAuthOptions } from './auth.js';
import {
  PredifiApiError,
  PredifiAuthError,
  PredifiNetworkError,
  PredifiValidationError,
  PredifiVersionError,
  extractApiError,
} from './errors.js';
import {
  redactPath,
  redactQueryKeys,
  safeInvoke,
  type PredifiInstrumentation,
  type RequestInfo,
} from './instrumentation.js';
import { isErrorEnvelope, isUnsupportedVersion, parseJson, unwrapEnvelope } from './internal.js';

export interface PredifiHttpOptions {
  /** Absolute HTTP(S) base URL, optionally including a path prefix. */
  baseUrl: string;
  /** Value sent as `Accept-Version`; 406 responses raise `PredifiVersionError`. */
  apiVersion?: string;
  /** Injectable fetch implementation, primarily for tests and non-standard runtimes. */
  fetch?: typeof fetch;
  /** Headers applied to every request. */
  headers?: Record<string, string>;
  /** Abort requests that take longer than this many milliseconds. */
  timeoutMs?: number;
  /**
   * Bearer-token injection with single-flight refresh on 401. Tokens are held
   * in memory only. A caller-supplied `Authorization` header always wins.
   */
  auth?: PredifiAuthOptions;
  /** Opt-in latency/retry/error hooks. Events are redacted; see `instrumentation.ts`. */
  instrumentation?: PredifiInstrumentation;
}

export interface RequestOptions {
  query?: Record<string, unknown>;
  method?: string;
  body?: unknown;
  headers?: HeadersInit;
  signal?: AbortSignal;
  /** Prefix the path with `/api/v1`. Defaults to `true`. */
  apiPrefix?: boolean;
}

/** Low-level HTTP transport shared by every typed resource. */
export class PredifiHttp {
  readonly baseUrl: URL;
  readonly apiVersion?: string;
  /** Version reported by the most recent response, when the server sends one. */
  lastApiVersion?: string;

  private readonly fetchImpl: typeof fetch;
  private readonly defaultHeaders: Headers;
  private readonly timeoutMs?: number;
  private readonly auth?: AuthSession;
  private readonly instrumentation?: PredifiInstrumentation;

  constructor(options: PredifiHttpOptions) {
    this.baseUrl = normalizeBaseUrl(options.baseUrl);
    this.apiVersion = options.apiVersion;
    this.fetchImpl = options.fetch ?? globalThis.fetch;
    if (typeof this.fetchImpl !== 'function') {
      throw new PredifiValidationError('a fetch implementation is required', 'fetch');
    }
    this.defaultHeaders = new Headers(options.headers);
    this.timeoutMs = options.timeoutMs;
    this.auth = options.auth ? new AuthSession(options.auth) : undefined;
    this.instrumentation = options.instrumentation;
  }

  /** Drop any refreshed token so the next request asks `auth.getToken` again. */
  clearAuthCache(): void {
    this.auth?.reset();
  }

  resolveUrl(path: string, apiPrefix = true): string {
    const cleanPath = path.replace(/^\/+/, '');
    const basePath = this.baseUrl.pathname.replace(/\/+$/, '');
    const prefix = apiPrefix ? `${basePath}/api/v1/` : `${basePath}/`;
    const url = new URL(this.baseUrl.toString());
    url.pathname = `${prefix}${cleanPath}`;
    url.search = '';
    url.hash = '';
    return url.toString();
  }

  async request<T>(path: string, options: RequestOptions = {}): Promise<T> {
    const { query, method = 'GET', body, headers, signal, apiPrefix = true } = options;
    const url = `${this.resolveUrl(path, apiPrefix)}${buildQuery(query)}`;

    const mergedHeaders = new Headers(this.defaultHeaders);
    if (this.apiVersion) {
      mergedHeaders.set('accept-version', this.apiVersion);
    }
    if (headers) {
      new Headers(headers).forEach((value, key) => mergedHeaders.set(key, value));
    }

    let payload: BodyInit | undefined;
    if (body !== undefined) {
      if (!mergedHeaders.has('content-type')) {
        mergedHeaders.set('content-type', 'application/json');
      }
      payload = typeof body === 'string' ? body : JSON.stringify(body);
    }

    const hooks = this.instrumentation;
    const clock = hooks?.now ?? (() => performance.now());
    const base: Omit<RequestInfo, 'attempt'> = {
      method,
      route: redactPath(path, apiPrefix),
      queryKeys: redactQueryKeys(query),
    };

    const callerOwnsAuth = mergedHeaders.has('authorization');
    const auth = callerOwnsAuth ? undefined : this.auth;

    let attempt = 1;
    let started = clock();
    let token: string | undefined;
    let response: Response;
    let rawBody: string;
    try {
      token = await auth?.token();
      while (true) {
        const attemptHeaders = new Headers(mergedHeaders);
        if (token) {
          attemptHeaders.set('authorization', `Bearer ${token}`);
        }
        safeInvoke(hooks?.onRequest, { ...base, attempt });
        started = clock();

        try {
          response = await this.fetchImpl(url, {
            method,
            headers: attemptHeaders,
            body: payload,
            signal: signal ?? (this.timeoutMs ? AbortSignal.timeout(this.timeoutMs) : undefined),
          });
          rawBody = await response.text();
        } catch (cause) {
          throw new PredifiNetworkError(`request to ${url} failed`, { cause });
        }

        safeInvoke(hooks?.onResponse, {
          ...base,
          attempt,
          status: response.status,
          ok: response.ok,
          durationMs: clock() - started,
        });

        if (response.status !== 401 || !auth?.canRefresh) {
          break;
        }
        if (attempt > 1) {
          throw this.unauthorizedAfterRefresh(response, rawBody);
        }

        token = await auth.refresh(token);
        safeInvoke(hooks?.onRetry, {
          ...base,
          attempt: attempt + 1,
          reason: 'auth_refresh',
          previousStatus: response.status,
        });
        attempt += 1;
      }

      const responseVersion =
        response.headers.get('x-api-version') ?? response.headers.get('x-predifi-api-version');
      if (responseVersion) {
        this.lastApiVersion = responseVersion;
      }

      const parsed = parseJson(rawBody);

      if (!response.ok) {
        if (response.status === 406 || isUnsupportedVersion(parsed)) {
          throw new PredifiVersionError(
            `API version ${this.apiVersion ?? '(unspecified)'} is not supported by ${this.baseUrl.origin}`,
            {
              status: response.status,
              requested: this.apiVersion,
              body: parsed ?? rawBody,
              rawBody,
              headers: response.headers,
            },
          );
        }
        throw PredifiApiError.fromResponse(response, parsed, rawBody);
      }

      if (isErrorEnvelope(parsed)) {
        const info = extractApiError(parsed, rawBody, response.status);
        throw new PredifiApiError(info.message, {
          ...info,
          status: response.status,
          body: parsed,
          rawBody,
          headers: response.headers,
        });
      }

      return unwrapEnvelope(parsed) as T;
    } catch (error) {
      safeInvoke(hooks?.onError, {
        ...base,
        attempt,
        durationMs: clock() - started,
        errorName: error instanceof Error ? error.name : 'UnknownError',
        status: error instanceof PredifiApiError ? error.status : undefined,
        errorCode: error instanceof PredifiApiError ? error.code : undefined,
        retryable: error instanceof PredifiApiError ? error.retryable : undefined,
      });
      throw error;
    }
  }

  private unauthorizedAfterRefresh(response: Response, rawBody: string): PredifiAuthError {
    const parsed = parseJson(rawBody);
    const info = extractApiError(parsed, rawBody, response.status);
    return new PredifiAuthError('request was rejected with 401 after refreshing the token', {
      ...info,
      reason: 'unauthorized_after_refresh',
      status: response.status,
      body: parsed ?? rawBody,
      rawBody,
      headers: response.headers,
    });
  }

  get<T>(path: string, options: RequestOptions = {}): Promise<T> {
    return this.request<T>(path, { ...options, method: 'GET' });
  }
}

export function normalizeBaseUrl(input: string): URL {
  let url: URL;
  try {
    url = new URL(input);
  } catch {
    throw new PredifiValidationError(`invalid base URL: ${input}`, 'baseUrl');
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw new PredifiValidationError('baseUrl must use http or https', 'baseUrl');
  }
  if (url.search || url.hash) {
    throw new PredifiValidationError('baseUrl must not include a query or fragment', 'baseUrl');
  }
  url.pathname = url.pathname.replace(/\/+$/, '');
  return url;
}

export function buildQuery(query?: Record<string, unknown>): string {
  if (!query) {
    return '';
  }

  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value === undefined || value === null) {
      continue;
    }
    if (Array.isArray(value)) {
      if (value.length > 0) {
        params.set(key, value.join(','));
      }
    } else if (typeof value === 'boolean') {
      params.set(key, value ? 'true' : 'false');
    } else {
      params.set(key, String(value));
    }
  }

  const serialized = params.toString();
  return serialized ? `?${serialized}` : '';
}
