import { createHmac, timingSafeEqual } from 'node:crypto';

import { PredifiError, PredifiValidationError } from './errors.js';
import { isPlainObject } from './internal.js';

/**
 * Consumer-side verification for PrediFi webhook deliveries.
 *
 * Scheme (version `v1`, see `sdk/webhook-conformance/README.md`):
 *
 *   X-Predifi-Signature: t=<unix seconds>,v1=<hex>[,v1=<hex>...]
 *   v1 = HMAC-SHA256(secret, "<t>." + <raw request body bytes>)
 *
 * Verification order is fixed so every SDK reports the same error for the same
 * input: header shape, timestamp skew, signature, envelope shape, replay.
 */

export const WEBHOOK_SIGNATURE_HEADER = 'x-predifi-signature';
export const DEFAULT_TOLERANCE_SECONDS = 300;
const MAX_SIGNATURES = 8;

export type WebhookErrorCode =
  | 'missing_signature'
  | 'malformed_signature_header'
  | 'timestamp_out_of_tolerance'
  | 'signature_mismatch'
  | 'malformed_envelope'
  | 'replayed_delivery';

export class PredifiWebhookError extends PredifiError {
  readonly code: WebhookErrorCode;

  constructor(code: WebhookErrorCode, message: string) {
    super(message);
    this.code = code;
  }
}

export interface WebhookEnvelope {
  /** Unique per delivery; the replay-protection key. */
  id: string;
  type: string;
  created_at: string;
  data: Record<string, unknown>;
}

/**
 * Remembers delivery ids so a captured, validly signed request cannot be
 * accepted twice.
 */
export interface ReplayGuard {
  /**
   * Record `id` and return `true`, or return `false` if it was already
   * recorded and has not expired. `expiresAt` is unix seconds.
   */
  claim(id: string, expiresAt: number): boolean | Promise<boolean>;
  /**
   * Forget `id`. Call this when your handler fails so the sender's retry of
   * the same delivery is not mistaken for a replay.
   */
  release?(id: string): void | Promise<void>;
}

/** Process-local guard. Use a shared store (Redis, SQL) behind several workers. */
export class MemoryReplayGuard implements ReplayGuard {
  private readonly seen = new Map<string, number>();

  constructor(private readonly clock: () => number = () => Math.floor(Date.now() / 1000)) {}

  claim(id: string, expiresAt: number): boolean {
    const now = this.clock();
    for (const [key, expiry] of this.seen) {
      if (expiry <= now) {
        this.seen.delete(key);
      }
    }
    if (this.seen.has(id)) {
      return false;
    }
    this.seen.set(id, expiresAt);
    return true;
  }

  release(id: string): void {
    this.seen.delete(id);
  }

  get size(): number {
    return this.seen.size;
  }
}

export interface VerifyWebhookOptions {
  /** The exact bytes received. Never a re-serialised parse of them. */
  rawBody: Uint8Array | string;
  /** Value of the `X-Predifi-Signature` header. */
  signatureHeader: string | null | undefined;
  /**
   * Every secret still allowed to verify. During rotation list the new secret
   * first and the old one until senders have switched.
   */
  secrets: ReadonlyArray<string | Uint8Array>;
  /** Unix seconds; defaults to the current time. */
  now?: number;
  toleranceSeconds?: number;
  replayGuard?: ReplayGuard;
}

interface ParsedHeader {
  timestamp: number;
  signatures: string[];
}

const HEX_SIG = /^[0-9a-fA-F]{64}$/;

export function parseSignatureHeader(header: string | null | undefined): ParsedHeader {
  if (header === null || header === undefined || header.trim() === '') {
    throw new PredifiWebhookError('missing_signature', 'signature header is missing');
  }

  let timestamp: number | undefined;
  const signatures: string[] = [];
  for (const part of header.split(',')) {
    const eq = part.indexOf('=');
    if (eq <= 0) {
      throw new PredifiWebhookError('malformed_signature_header', 'header entry is not key=value');
    }
    const key = part.slice(0, eq).trim();
    const value = part.slice(eq + 1).trim();
    if (key === 't') {
      if (timestamp !== undefined || !/^[0-9]{1,15}$/.test(value)) {
        throw new PredifiWebhookError('malformed_signature_header', 't must appear once as digits');
      }
      timestamp = Number(value);
    } else if (key === 'v1') {
      if (!HEX_SIG.test(value)) {
        throw new PredifiWebhookError('malformed_signature_header', 'v1 must be 64 hex characters');
      }
      signatures.push(value.toLowerCase());
    }
    // Unknown keys (future schemes) are ignored on purpose.
  }

  if (timestamp === undefined) {
    throw new PredifiWebhookError('malformed_signature_header', 'header has no t= timestamp');
  }
  if (signatures.length === 0 || signatures.length > MAX_SIGNATURES) {
    throw new PredifiWebhookError(
      'malformed_signature_header',
      `header must carry between 1 and ${MAX_SIGNATURES} v1 signatures`,
    );
  }
  return { timestamp, signatures };
}

function toBytes(body: Uint8Array | string): Uint8Array {
  return typeof body === 'string' ? new TextEncoder().encode(body) : body;
}

function computeSignature(secret: string | Uint8Array, timestamp: number, body: Uint8Array): string {
  return createHmac('sha256', secret).update(`${timestamp}.`).update(body).digest('hex');
}

/** Build an `X-Predifi-Signature` value. For senders and for consumer tests. */
export function signWebhook(options: {
  secret: string | Uint8Array;
  timestamp: number;
  rawBody: Uint8Array | string;
}): string {
  const sig = computeSignature(options.secret, options.timestamp, toBytes(options.rawBody));
  return `t=${options.timestamp},v1=${sig}`;
}

function parseEnvelope(body: Uint8Array): WebhookEnvelope {
  let value: unknown;
  try {
    const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(body);
    value = JSON.parse(text);
  } catch {
    throw new PredifiWebhookError('malformed_envelope', 'body is not valid UTF-8 JSON');
  }
  if (!isPlainObject(value)) {
    throw new PredifiWebhookError('malformed_envelope', 'envelope must be a JSON object');
  }
  const { id, type, created_at: createdAt, data } = value;
  if (typeof id !== 'string' || id === '' || id.length > 255) {
    throw new PredifiWebhookError('malformed_envelope', 'id must be a non-empty string');
  }
  if (typeof type !== 'string' || type === '') {
    throw new PredifiWebhookError('malformed_envelope', 'type must be a non-empty string');
  }
  if (typeof createdAt !== 'string' || createdAt === '') {
    throw new PredifiWebhookError('malformed_envelope', 'created_at must be a non-empty string');
  }
  if (!isPlainObject(data)) {
    throw new PredifiWebhookError('malformed_envelope', 'data must be a JSON object');
  }
  return { id, type, created_at: createdAt, data };
}

/**
 * Verify a delivery and return its envelope, or throw `PredifiWebhookError`.
 *
 * Only a delivery that passes every check reaches the replay guard, so
 * unauthenticated traffic can never fill the guard.
 */
export async function verifyWebhook(options: VerifyWebhookOptions): Promise<WebhookEnvelope> {
  const { secrets, replayGuard } = options;
  const tolerance = options.toleranceSeconds ?? DEFAULT_TOLERANCE_SECONDS;
  if (secrets.length === 0) {
    throw new PredifiValidationError('at least one webhook secret is required', 'secrets');
  }
  if (!Number.isFinite(tolerance) || tolerance < 0) {
    throw new PredifiValidationError('toleranceSeconds must be >= 0', 'toleranceSeconds');
  }

  const header = parseSignatureHeader(options.signatureHeader);
  const now = options.now ?? Math.floor(Date.now() / 1000);
  if (Math.abs(now - header.timestamp) > tolerance) {
    throw new PredifiWebhookError(
      'timestamp_out_of_tolerance',
      `timestamp is outside the ${tolerance}s tolerance`,
    );
  }

  const body = toBytes(options.rawBody);
  let matched = false;
  for (const secret of secrets) {
    const expected = Buffer.from(computeSignature(secret, header.timestamp, body), 'hex');
    for (const candidate of header.signatures) {
      if (timingSafeEqual(expected, Buffer.from(candidate, 'hex'))) {
        matched = true;
      }
    }
  }
  if (!matched) {
    throw new PredifiWebhookError('signature_mismatch', 'no signature matched a known secret');
  }

  const envelope = parseEnvelope(body);

  if (replayGuard) {
    const fresh = await replayGuard.claim(envelope.id, header.timestamp + tolerance + 1);
    if (!fresh) {
      throw new PredifiWebhookError('replayed_delivery', `delivery ${envelope.id} was already seen`);
    }
  }
  return envelope;
}
