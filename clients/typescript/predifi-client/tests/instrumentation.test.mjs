import test from 'node:test';
import assert from 'node:assert/strict';

import { PredifiClient, redactPath, redactQueryKeys } from '../dist/index.js';

const ADDRESS = 'GBRPYHIL2CI3FNQ4BXLFMNDLFJUNPU2HY3ZMFSHONUCEOASW7QC7OX2H';
const SEED = 'SAV76USXIJOBMEQXPANUOQM6F5LIOTLPDIDVRJBFFE2MDJXG24TAPUU7';
const TOKEN = 'tok-super-secret';

const json = (body, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
const FEES = { status: 'success', data: { treasury_fee_bps: 1, referral_fee_bps: 2 } };

function recorder() {
  const events = [];
  return {
    events,
    hooks: {
      onRequest: (e) => events.push(['request', e]),
      onResponse: (e) => events.push(['response', e]),
      onRetry: (e) => events.push(['retry', e]),
      onError: (e) => events.push(['error', e]),
    },
  };
}

test('redactPath keeps route words and collapses addresses, ids, seeds, hashes and tokens', () => {
  assert.equal(redactPath('pools'), '/api/v1/pools');
  assert.equal(redactPath('pools/42/leaderboard'), '/api/v1/pools/:param/leaderboard');
  assert.equal(redactPath(`users/${ADDRESS}/history`), '/api/v1/users/:param/history');
  assert.equal(redactPath(`referrals/${SEED}`), '/api/v1/referrals/:param');
  assert.equal(redactPath(`x/${'ab12'.repeat(16)}`), '/api/v1/x/:param');
  assert.equal(redactPath('eyJhbGciOi.eyJzdWIi.sig'), '/api/v1/:param');
  assert.equal(redactPath('health', false), '/health');
  assert.equal(redactPath('pools?secret=1'), '/api/v1/pools');
});

test('redactQueryKeys returns sorted names only and drops undefined values', () => {
  assert.deepEqual(
    redactQueryKeys({ status: 'open', limit: 5, skip: undefined, address: ADDRESS }),
    ['address', 'limit', 'status'],
  );
  assert.deepEqual(redactQueryKeys({ [`${ADDRESS} bad key`]: 1 }), ['?']);
  assert.deepEqual(redactQueryKeys(undefined), []);
});

test('without instrumentation the client behaves exactly as before', async () => {
  const c = new PredifiClient({ baseUrl: 'https://api.test', fetch: async () => json(FEES) });
  assert.equal((await c.fees()).treasury_fee_bps, 1);
});

test('success path emits request then response with latency from the injected clock', async () => {
  const { events, hooks } = recorder();
  let tick = 0;
  const c = new PredifiClient({
    baseUrl: 'https://api.test',
    fetch: async () =>
      json({
        status: 'success',
        data: { pools: [], total: 0, limit: 1, offset: 0, status: 'open', sort_by: 'x' },
      }),
    instrumentation: { ...hooks, now: () => (tick += 25) },
  });
  await c.pools.list({ status: 'open', limit: 1 });
  assert.deepEqual(events.map(([kind]) => kind), ['request', 'response']);
  assert.deepEqual(events[0][1], {
    method: 'GET',
    route: '/api/v1/pools',
    queryKeys: ['limit', 'status'],
    attempt: 1,
  });
  assert.equal(events[1][1].status, 200);
  assert.equal(events[1][1].ok, true);
  assert.equal(events[1][1].durationMs, 25);
});

test('nothing sensitive reaches any event: tokens, addresses, query values, hosts, messages', async () => {
  const { events, hooks } = recorder();
  const c = new PredifiClient({
    baseUrl: 'https://secret-host.internal/prefix',
    fetch: async (url, init) => {
      const auth = new Headers(init.headers).get('authorization');
      if (String(url).includes('/pools/')) {
        return json({ status: 'error', error: { code: 'NOPE', message: `no ${ADDRESS} ${TOKEN}` } }, 404);
      }
      return auth === `Bearer fresh-${TOKEN}`
        ? json({ status: 'success', data: { address: ADDRESS, predictions: [], limit: 1, offset: 0 } })
        : json(
            { status: 'error', error: { code: 'TOKEN_EXPIRED', message: `bad token ${ADDRESS} ${TOKEN}` } },
            401,
          );
    },
    auth: { getToken: () => TOKEN, refresh: () => `fresh-${TOKEN}` },
    headers: { 'x-api-key': `key-${TOKEN}` },
    instrumentation: hooks,
  });
  await c.users.history(ADDRESS, { limit: 3, offset: 9 });
  await assert.rejects(c.pools.get(ADDRESS));

  const dump = JSON.stringify(events);
  for (const secret of [TOKEN, ADDRESS, SEED, 'secret-host', 'prefix', 'x-api-key', 'bad token', 'Bearer']) {
    assert.ok(!dump.includes(secret), `leaked ${secret}`);
  }
  assert.ok(dump.includes('/api/v1/users/:param/history'));
});

test('auth refresh emits a retry event with attempt 2 and the previous status', async () => {
  const { events, hooks } = recorder();
  const c = new PredifiClient({
    baseUrl: 'https://api.test',
    fetch: async (_url, init) =>
      new Headers(init.headers).get('authorization') === 'Bearer b'
        ? json(FEES)
        : json({ status: 'error', error: { code: 'TOKEN_EXPIRED' } }, 401),
    auth: { getToken: () => 'a', refresh: () => 'b' },
    instrumentation: hooks,
  });
  await c.fees();
  assert.deepEqual(
    events.map(([kind, e]) => `${kind}:${e.attempt}`),
    ['request:1', 'response:1', 'retry:2', 'request:2', 'response:2'],
  );
  const retry = events.find(([kind]) => kind === 'retry')[1];
  assert.equal(retry.reason, 'auth_refresh');
  assert.equal(retry.previousStatus, 401);
});

test('API failures emit onError with class, status and server code but not the message', async () => {
  const { events, hooks } = recorder();
  const c = new PredifiClient({
    baseUrl: 'https://api.test',
    fetch: async () =>
      json(
        { status: 'error', error: { code: 'POOL_NOT_FOUND', message: 'no pool for GABC', retryable: false } },
        404,
      ),
    instrumentation: hooks,
  });
  await assert.rejects(c.pools.get(5));
  const error = events.find(([kind]) => kind === 'error')[1];
  assert.equal(error.errorName, 'PredifiApiError');
  assert.equal(error.status, 404);
  assert.equal(error.errorCode, 'POOL_NOT_FOUND');
  assert.equal(error.retryable, false);
  assert.equal(error.route, '/api/v1/pools/:param');
  assert.ok(!JSON.stringify(error).includes('GABC'));
});

test('network failures emit onError once and do not expose the transport message', async () => {
  const { events, hooks } = recorder();
  const c = new PredifiClient({
    baseUrl: 'https://api.test',
    fetch: async () => {
      throw new TypeError('connect ECONNREFUSED 10.0.0.9');
    },
    instrumentation: hooks,
  });
  await assert.rejects(c.fees());
  const errors = events.filter(([kind]) => kind === 'error');
  assert.equal(errors.length, 1);
  assert.equal(errors[0][1].errorName, 'PredifiNetworkError');
  assert.ok(!JSON.stringify(events).includes('10.0.0.9'));
});

test('throwing or rejecting hooks never break the request', async () => {
  const c = new PredifiClient({
    baseUrl: 'https://api.test',
    fetch: async () => json(FEES),
    instrumentation: {
      onRequest: () => {
        throw new Error('hook bug');
      },
      onResponse: async () => {
        throw new Error('async hook bug');
      },
    },
  });
  assert.equal((await c.fees()).treasury_fee_bps, 1);
  await new Promise((resolve) => setImmediate(resolve)); // an unhandled rejection would fail the run
});
