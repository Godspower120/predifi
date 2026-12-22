import test from 'node:test';
import assert from 'node:assert/strict';

import { PredifiApiError, PredifiAuthError, PredifiClient } from '../dist/index.js';

const FEES = { status: 'success', data: { treasury_fee_bps: 1, referral_fee_bps: 2 } };

const ok = () =>
  new Response(JSON.stringify(FEES), { status: 200, headers: { 'content-type': 'application/json' } });
const unauthorized = () =>
  new Response(
    JSON.stringify({ status: 'error', error: { code: 'TOKEN_EXPIRED', message: 'expired' } }),
    { status: 401, headers: { 'content-type': 'application/json' } },
  );

/** Fetch stub that records the Authorization header of every call. */
function harness(handler) {
  const calls = [];
  const fetchImpl = async (url, init = {}) => {
    const auth = new Headers(init.headers).get('authorization');
    calls.push({ url: String(url), auth });
    return handler(auth, calls.length);
  };
  return { calls, fetchImpl };
}

const acceptsFresh = (auth) => (auth === 'Bearer fresh' ? ok() : unauthorized());

function client(fetchImpl, auth, extra = {}) {
  return new PredifiClient({ baseUrl: 'https://api.test', fetch: fetchImpl, auth, ...extra });
}

test('injects a bearer token from getToken and sends none when unavailable', async () => {
  const { calls, fetchImpl } = harness(() => ok());
  await client(fetchImpl, { getToken: async () => 'tok-1' }).fees();
  await client(fetchImpl, { getToken: () => undefined }).fees();
  assert.equal(calls[0].auth, 'Bearer tok-1');
  assert.equal(calls[1].auth, null);
});

test('a caller-supplied Authorization header is never overridden or refreshed', async () => {
  let refreshes = 0;
  const { calls, fetchImpl } = harness(() => unauthorized());
  const c = client(
    fetchImpl,
    { getToken: () => 'tok', refresh: () => (refreshes++, 'new') },
    { headers: { authorization: 'Bearer caller' } },
  );
  await assert.rejects(
    c.fees(),
    (e) => e instanceof PredifiApiError && !(e instanceof PredifiAuthError),
  );
  assert.equal(calls.length, 1);
  assert.equal(calls[0].auth, 'Bearer caller');
  assert.equal(refreshes, 0);
});

test('401 triggers one refresh and one retry; the refreshed token is reused afterwards', async () => {
  const { calls, fetchImpl } = harness(acceptsFresh);
  let refreshes = 0;
  const c = client(fetchImpl, {
    getToken: () => 'stale',
    refresh: async () => (refreshes++, 'fresh'),
  });

  assert.equal((await c.fees()).treasury_fee_bps, 1);
  assert.deepEqual(calls.map((x) => x.auth), ['Bearer stale', 'Bearer fresh']);
  assert.equal(refreshes, 1);

  await c.fees();
  assert.equal(calls[2].auth, 'Bearer fresh');
  assert.equal(refreshes, 1);
});

test('concurrent 401s share a single refresh call', async () => {
  const { calls, fetchImpl } = harness(acceptsFresh);
  let refreshes = 0;
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  const c = client(fetchImpl, {
    getToken: () => 'stale',
    refresh: async () => {
      refreshes++;
      await gate;
      return 'fresh';
    },
  });

  const pending = Promise.all([c.fees(), c.fees(), c.fees(), c.fees()]);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(refreshes, 1, 'all four requests wait on the same refresh');
  release();
  await pending;

  assert.equal(refreshes, 1);
  assert.equal(calls.filter((x) => x.auth === 'Bearer stale').length, 4);
  assert.equal(calls.filter((x) => x.auth === 'Bearer fresh').length, 4);
});

test('a request rejected after another request already refreshed retries without a second refresh', async () => {
  const { calls, fetchImpl } = harness(acceptsFresh);
  let refreshes = 0;
  let secondInFlight;
  const started = new Promise((resolve) => (secondInFlight = resolve));
  let releaseSecond;
  const gate = new Promise((resolve) => (releaseSecond = resolve));
  let n = 0;
  const slowSecond = async (url, init) => {
    if (++n === 2) {
      secondInFlight();
      await gate; // held while it still carries the stale token
    }
    return fetchImpl(url, init);
  };
  const c = client(slowSecond, {
    getToken: () => 'stale',
    refresh: async () => (refreshes++, 'fresh'),
  });

  const first = c.fees();
  const second = c.fees();
  await started;
  await first; // finishes a full refresh cycle
  releaseSecond(); // second now receives 401 for the stale token
  await second;

  assert.equal(refreshes, 1);
  assert.equal(calls.at(-1).auth, 'Bearer fresh');
});

test('refresh failure raises PredifiAuthError(refresh_failed) with the cause and does not retry', async () => {
  const { calls, fetchImpl } = harness(() => unauthorized());
  const boom = new Error('refresh endpoint down');
  const c = client(fetchImpl, { getToken: () => 'stale', refresh: () => Promise.reject(boom) });
  await assert.rejects(c.fees(), (e) => {
    assert.ok(e instanceof PredifiAuthError);
    assert.equal(e.reason, 'refresh_failed');
    assert.equal(e.cause, boom);
    return true;
  });
  assert.equal(calls.length, 1);
});

test('a failed refresh is not cached: the next request tries again', async () => {
  const { fetchImpl } = harness(acceptsFresh);
  let attempts = 0;
  const c = client(fetchImpl, {
    getToken: () => 'stale',
    refresh: async () => {
      if (++attempts === 1) throw new Error('first try fails');
      return 'fresh';
    },
  });
  await assert.rejects(c.fees(), (e) => e.reason === 'refresh_failed');
  await c.fees();
  assert.equal(attempts, 2);
});

test('still 401 after refresh raises unauthorized_after_refresh and does not loop', async () => {
  const { calls, fetchImpl } = harness(() => unauthorized());
  let refreshes = 0;
  const c = client(fetchImpl, {
    getToken: () => 'stale',
    refresh: () => (refreshes++, 'still-bad'),
  });
  await assert.rejects(c.fees(), (e) => {
    assert.ok(e instanceof PredifiAuthError && e instanceof PredifiApiError);
    assert.equal(e.reason, 'unauthorized_after_refresh');
    assert.equal(e.status, 401);
    assert.equal(e.code, 'TOKEN_EXPIRED');
    return true;
  });
  assert.equal(calls.length, 2);
  assert.equal(refreshes, 1);
});

test('401 without a refresh function stays a plain PredifiApiError (backwards compatible)', async () => {
  const { fetchImpl } = harness(() => unauthorized());
  const c = client(fetchImpl, { getToken: () => 'tok' });
  await assert.rejects(
    c.fees(),
    (e) => e instanceof PredifiApiError && !(e instanceof PredifiAuthError) && e.status === 401,
  );
});

test('getToken throwing fails fast with token_unavailable and sends no request', async () => {
  const { calls, fetchImpl } = harness(() => ok());
  const c = client(fetchImpl, {
    getToken: () => {
      throw new Error('keychain locked');
    },
  });
  await assert.rejects(c.fees(), (e) => e instanceof PredifiAuthError && e.reason === 'token_unavailable');
  assert.equal(calls.length, 0);
});

test('refresh resolving to an empty token is rejected', async () => {
  const { fetchImpl } = harness(() => unauthorized());
  const c = client(fetchImpl, { getToken: () => 'stale', refresh: () => '' });
  await assert.rejects(c.fees(), (e) => e instanceof PredifiAuthError && e.reason === 'refresh_failed');
});

test('clearAuthCache makes the client ask getToken again', async () => {
  const { calls, fetchImpl } = harness((auth) =>
    auth === 'Bearer fresh' || auth === 'Bearer after-logout' ? ok() : unauthorized(),
  );
  let current = 'stale';
  const c = client(fetchImpl, { getToken: () => current, refresh: () => 'fresh' });
  await c.fees();
  current = 'after-logout';
  c.clearAuthCache();
  await c.fees();
  assert.equal(calls.at(-1).auth, 'Bearer after-logout');
});

test('the client never reads or writes web storage', async () => {
  const touched = [];
  const trap = new Proxy({}, { get: (_t, prop) => (touched.push(String(prop)), () => null) });
  globalThis.localStorage = trap;
  globalThis.sessionStorage = trap;
  try {
    const { fetchImpl } = harness(acceptsFresh);
    await client(fetchImpl, { getToken: () => 'stale', refresh: () => 'fresh' }).fees();
    assert.deepEqual(touched, []);
  } finally {
    delete globalThis.localStorage;
    delete globalThis.sessionStorage;
  }
});
