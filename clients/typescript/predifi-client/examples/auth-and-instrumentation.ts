import { PredifiAuthError, PredifiClient } from '@predifi/client';

// Keep tokens in memory (or in your own secure store). The client never
// persists them and never reads `localStorage`.
let accessToken: string | undefined = process.env.PREDIFI_ACCESS_TOKEN;

async function refreshAccessToken(): Promise<string> {
  // Call your identity provider here. Concurrent 401s share this one call.
  accessToken = process.env.PREDIFI_REFRESHED_TOKEN ?? 'replace-me';
  return accessToken;
}

const client = new PredifiClient({
  baseUrl: 'http://localhost:3000',
  auth: {
    getToken: () => accessToken,
    refresh: refreshAccessToken,
  },
  // Opt-in. Events carry route templates, status, attempt and latency only:
  // never tokens, signatures, addresses, query values, bodies or hosts.
  instrumentation: {
    onResponse: ({ method, route, status, durationMs }) => {
      console.log(`${method} ${route} -> ${status} in ${durationMs.toFixed(1)}ms`);
    },
    onRetry: ({ route, attempt, reason }) => {
      console.warn(`retrying ${route} (attempt ${attempt}, ${reason})`);
    },
    onError: ({ route, errorName, errorCode }) => {
      console.error(`${route} failed: ${errorName} ${errorCode ?? ''}`);
    },
  },
});

async function main(): Promise<void> {
  try {
    console.log(await client.fees());
  } catch (error) {
    if (error instanceof PredifiAuthError) {
      // reason: 'token_unavailable' | 'refresh_failed' | 'unauthorized_after_refresh'
      console.error('authentication failed:', error.reason);
      return;
    }
    throw error;
  }
}

void main();

// On logout, drop the refreshed token so getToken() is consulted again.
export const logout = (): void => {
  accessToken = undefined;
  client.clearAuthCache();
};
