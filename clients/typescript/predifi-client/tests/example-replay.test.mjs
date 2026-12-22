import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import ts from 'typescript';

import { signWebhook } from '../dist/webhooks.js';

const SECRET = 'whsec_example_test';

function freePort() {
  return new Promise((resolve, reject) => {
    const probe = createServer();
    probe.once('error', reject);
    probe.listen(0, '127.0.0.1', () => {
      const { port } = probe.address();
      probe.close(() => resolve(port));
    });
  });
}

async function waitUntilUp(url) {
  for (let i = 0; i < 100; i++) {
    try {
      await fetch(url, { method: 'POST', body: '{}' });
      return;
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }
  throw new Error('example server did not start');
}

test('examples/webhook-consumer.ts rejects a replayed delivery over real HTTP', async () => {
  const source = readFileSync(
    fileURLToPath(new URL('../examples/webhook-consumer.ts', import.meta.url)),
    'utf8',
  );
  const distWebhooks = pathToFileURL(fileURLToPath(new URL('../dist/webhooks.js', import.meta.url)));
  const js = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 },
  }).outputText.replace('@predifi/client/webhooks', distWebhooks.href);

  const dir = mkdtempSync(join(tmpdir(), 'predifi-example-'));
  const file = join(dir, 'webhook-consumer.mjs');
  writeFileSync(file, js);

  const port = await freePort();
  const child = spawn(process.execPath, [file], {
    env: { ...process.env, PORT: String(port), PREDIFI_WEBHOOK_SECRET: SECRET },
    stdio: 'ignore',
  });

  try {
    const url = `http://127.0.0.1:${port}/`;
    await waitUntilUp(url);

    const now = Math.floor(Date.now() / 1000);
    const body = JSON.stringify({
      id: 'evt_example_1',
      type: 'pool.created',
      created_at: new Date().toISOString(),
      data: { pool_id: 1 },
    });
    const send = (signature, payload = body) =>
      fetch(url, { method: 'POST', body: payload, headers: { 'x-predifi-signature': signature } });

    const signature = signWebhook({ secret: SECRET, timestamp: now, rawBody: body });

    assert.equal((await send(signature)).status, 204, 'first delivery is accepted');
    const replay = await send(signature);
    assert.equal(replay.status, 409, 'identical replay is rejected');
    assert.deepEqual(await replay.json(), { error: 'replayed_delivery' });

    const resigned = signWebhook({ secret: SECRET, timestamp: now + 1, rawBody: body });
    assert.equal((await send(resigned)).status, 409, 're-signed duplicate id is rejected');

    const forged = signWebhook({ secret: 'wrong', timestamp: now, rawBody: body });
    assert.equal((await send(forged)).status, 400, 'bad signature is rejected');

    const stale = signWebhook({ secret: SECRET, timestamp: now - 3600, rawBody: body });
    assert.equal((await send(stale)).status, 400, 'old timestamp is rejected');
  } finally {
    child.kill();
    rmSync(dir, { recursive: true, force: true });
  }
});
