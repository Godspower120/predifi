import { createServer } from 'node:http';

import {
  MemoryReplayGuard,
  PredifiWebhookError,
  verifyWebhook,
  WEBHOOK_SIGNATURE_HEADER,
} from '@predifi/client/webhooks';

// Current secret first; keep the previous one only while senders rotate.
const secrets = [process.env.PREDIFI_WEBHOOK_SECRET ?? '', process.env.PREDIFI_WEBHOOK_SECRET_PREVIOUS ?? '']
  .filter((secret) => secret !== '');

// One guard per process. Behind several workers, implement ReplayGuard on a
// shared store (e.g. Redis `SET key NX EX`) instead.
const replayGuard = new MemoryReplayGuard();

async function readRawBody(request: AsyncIterable<Buffer | string>): Promise<Buffer> {
  const chunks: Buffer[] = [];
  for await (const chunk of request) {
    chunks.push(typeof chunk === 'string' ? Buffer.from(chunk) : chunk);
  }
  return Buffer.concat(chunks); // the exact bytes that were signed
}

const server = createServer(async (request, response) => {
  const rawBody = await readRawBody(request);

  try {
    const event = await verifyWebhook({
      rawBody,
      signatureHeader: request.headers[WEBHOOK_SIGNATURE_HEADER] as string | undefined,
      secrets,
      replayGuard,
    });

    try {
      console.log(`handling ${event.type} (${event.id})`);
      // ... your idempotent business logic ...
    } catch (error) {
      // Let the sender's retry through instead of rejecting it as a replay.
      await replayGuard.release(event.id);
      throw error;
    }
    response.writeHead(204).end();
  } catch (error) {
    if (error instanceof PredifiWebhookError) {
      // A replayed delivery was already handled once: acknowledge nothing new.
      const status = error.code === 'replayed_delivery' ? 409 : 400;
      response.writeHead(status, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ error: error.code }));
      return;
    }
    response.writeHead(500).end();
  }
});

server.listen(Number(process.env.PORT ?? 8787));
