import { PredifiAuthError } from './errors.js';

/**
 * Supplies bearer tokens to the client without the client ever persisting one.
 *
 * Tokens live only in memory: `getToken` is consulted for the first request,
 * and a token returned by `refresh` is kept for the lifetime of the client
 * instance. Nothing is written to `localStorage`, cookies, or disk.
 */
export interface PredifiAuthOptions {
  /**
   * Returns the current access token, or `undefined` to send the request
   * unauthenticated. Called until a refresh has produced a newer token.
   */
  getToken: () => string | undefined | Promise<string | undefined>;
  /**
   * Obtains a new access token after the server answered `401`. When omitted,
   * a `401` is surfaced unchanged as a `PredifiApiError`.
   *
   * Concurrent `401`s share one in-flight call to this function.
   */
  refresh?: () => string | Promise<string>;
}

/** In-memory token holder with single-flight refresh. */
export class AuthSession {
  private current: string | undefined;
  private hasCurrent = false;
  private inflight: Promise<string> | undefined;

  constructor(private readonly options: PredifiAuthOptions) {
    if (typeof options.getToken !== 'function') {
      throw new TypeError('auth.getToken must be a function');
    }
  }

  get canRefresh(): boolean {
    return typeof this.options.refresh === 'function';
  }

  /** Token to attach to the next request, or `undefined` for none. */
  async token(): Promise<string | undefined> {
    if (this.hasCurrent) {
      return this.current;
    }
    try {
      return await this.options.getToken();
    } catch (cause) {
      throw new PredifiAuthError('auth.getToken failed', { reason: 'token_unavailable', cause });
    }
  }

  /**
   * Replace `stale` (the token a rejected request carried) with a fresh one.
   *
   * If another request already refreshed past `stale`, that token is returned
   * without a second refresh; if a refresh is running, callers await it.
   */
  async refresh(stale: string | undefined): Promise<string> {
    if (this.hasCurrent && this.current !== stale) {
      return this.current as string;
    }
    if (!this.inflight) {
      const run = async (): Promise<string> => {
        const refreshed = await (this.options.refresh as () => string | Promise<string>)();
        if (typeof refreshed !== 'string' || refreshed === '') {
          throw new TypeError('auth.refresh must resolve to a non-empty token');
        }
        this.current = refreshed;
        this.hasCurrent = true;
        return refreshed;
      };
      this.inflight = run().finally(() => {
        this.inflight = undefined;
      });
    }
    try {
      return await this.inflight;
    } catch (cause) {
      throw new PredifiAuthError('token refresh failed', { reason: 'refresh_failed', cause });
    }
  }

  /** Forget any refreshed token so the next request calls `getToken` again. */
  reset(): void {
    this.current = undefined;
    this.hasCurrent = false;
  }
}
