import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import {
  MemoryReplayGuard,
  PredifiWebhookError,
  signWebhook,
  verifyWebhook,
} from '../dist/webhooks.js';
import { PredifiValidationError } from '../dist/index.js';

const fixtures = JSON.parse(
  readFileSync(
    fileURLToPath(new URL('../../../../sdk/webhook-conformance/fixtures/v1.json', import.meta.url)),
    'utf8',
  ),
);

const rawBody = (vector) =>
  vector.body_base64 !== undefined ? Buffer.from(vector.body_base64, 'base64') : vector.body;

async function run(vector, extra = {}) {
  try {
    const envelope = await verifyWebhook({
      rawBody: rawBody(vector),
      signatureHeader: vector.signature_header,
      secrets: vector.secrets,
      now: vector.now,
      toleranceSeconds: fixtures.tolerance_seconds,
      ...extra,
    });
    return { ok: true, event_id: envelope.id };
  } catch (error) {
    assert.ok(error instanceof PredifiWebhookError, `unexpected error: ${error}`);
    return { ok: false, code: error.code };
  }
}

for (const vector of fixtures.cases) {
  test(`conformance: ${vector.name}`, async () => {
    assert.deepEqual(await run(vector), vector.expect, vector.description);
  });
}

for (const sequence of fixtures.sequences) {
  test(`conformance sequence: ${sequence.name}`, async () => {
    let clock = 0;
    const guard = new MemoryReplayGuard(() => clock);
    for (const [index, entry] of sequence.steps.entries()) {
      if (entry.action === 'release') {
        guard.release(entry.id);
        continue;
      }
      clock = entry.now;
      const actual = await run({ ...entry, secrets: sequence.secrets }, { replayGuard: guard });
      assert.deepEqual(actual, entry.expect, `${sequence.description} (step ${index + 1})`);
    }
  });
}

test('signWebhook output verifies and round-trips through verifyWebhook', async () => {
  const body = JSON.stringify({ id: 'evt_x', type: 't', created_at: 'now', data: {} });
  const header = signWebhook({ secret: 's3cret', timestamp: 1000, rawBody: body });
  const envelope = await verifyWebhook({
    rawBody: body,
    signatureHeader: header,
    secrets: ['s3cret'],
    now: 1000,
  });
  assert.equal(envelope.id, 'evt_x');
});

test('an async replay guard is awaited', async () => {
  const seen = new Set();
  const guard = {
    async claim(id) {
      await Promise.resolve();
      return seen.has(id) ? false : (seen.add(id), true);
    },
  };
  const body = JSON.stringify({ id: 'evt_async', type: 't', created_at: 'now', data: {} });
  const options = {
    rawBody: body,
    signatureHeader: signWebhook({ secret: 'k', timestamp: 50, rawBody: body }),
    secrets: ['k'],
    now: 50,
    replayGuard: guard,
  };
  await verifyWebhook(options);
  await assert.rejects(verifyWebhook(options), { code: 'replayed_delivery' });
});

test('configuration mistakes are validation errors, not webhook errors', async () => {
  await assert.rejects(
    verifyWebhook({ rawBody: '{}', signatureHeader: 't=1,v1=' + 'a'.repeat(64), secrets: [] }),
    PredifiValidationError,
  );
  await assert.rejects(
    verifyWebhook({
      rawBody: '{}',
      signatureHeader: 't=1,v1=' + 'a'.repeat(64),
      secrets: ['k'],
      toleranceSeconds: -1,
    }),
    PredifiValidationError,
  );
});

test('MemoryReplayGuard prunes expired ids', () => {
  let clock = 100;
  const guard = new MemoryReplayGuard(() => clock);
  assert.equal(guard.claim('a', 150), true);
  assert.equal(guard.claim('a', 150), false);
  clock = 150;
  assert.equal(guard.claim('b', 400), true);
  assert.equal(guard.size, 1);
  assert.equal(guard.claim('a', 500), true);
});
