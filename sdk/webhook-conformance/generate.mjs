#!/usr/bin/env node
// Generates fixtures/v1.json: language-neutral conformance vectors for the
// PrediFi webhook signature scheme. Deliberately uses only node:crypto and no
// SDK code, so the vectors are an independent statement of the spec.
//
//   node generate.mjs           rewrite fixtures/v1.json
//   node generate.mjs --check   exit 1 if the committed file is stale
import { createHmac } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const outPath = join(here, 'fixtures', 'v1.json');

// Test-only secrets. They protect nothing.
const SECRETS = {
  current: 'whsec_test_current_0001',
  previous: 'whsec_test_previous_0001',
  retired: 'whsec_test_retired_0001',
};
const NOW = 1767225600; // 2026-01-01T00:00:00Z
const TOLERANCE = 300;

const sign = (secret, t, bytes) =>
  createHmac('sha256', secret).update(`${t}.`).update(bytes).digest('hex');
const bytesOf = (body) => (typeof body === 'string' ? Buffer.from(body, 'utf8') : body);
const header = (t, ...sigs) => `t=${t},${sigs.map((s) => `v1=${s}`).join(',')}`;
const signedHeader = (secret, t, body) => header(t, sign(secret, t, bytesOf(body)));

const envelope = (id, extra = {}) =>
  JSON.stringify({
    id,
    type: 'pool.created',
    created_at: '2026-01-01T00:00:00Z',
    data: { pool_id: 7 },
    ...extra,
  });

function body(b) {
  return Buffer.isBuffer(b) ? { body_base64: b.toString('base64') } : { body: b };
}

function ok(id) {
  return { ok: true, event_id: id };
}
function fail(code) {
  return { ok: false, code };
}

function kase(name, description, { now = NOW, secrets = ['current'], b, sig, expect }) {
  return {
    name,
    description,
    now,
    secrets: secrets.map((s) => SECRETS[s]),
    ...body(b),
    signature_header: sig,
    expect,
  };
}

const A = envelope('evt_0001');
const goodSig = signedHeader(SECRETS.current, NOW, A);
const hexOf = (secret, t = NOW, b = A) => sign(secret, t, bytesOf(b));

const cases = [];
const add = (...args) => cases.push(kase(...args));

// --- raw-byte signing ------------------------------------------------------
add('valid_basic', 'Compact JSON signed with the current secret.', {
  b: A,
  sig: goodSig,
  expect: ok('evt_0001'),
});

const pretty =
  '{\n  "data": {"note": "café ✓ \\u00e9", "pool_id": 7},\n  "type": "pool.created",\n' +
  '  "id": "evt_0002",   "created_at": "2026-01-01T00:00:00Z"\n}\n';
add(
  'valid_signature_over_raw_bytes',
  'Whitespace, key order and non-ASCII text are part of the signed bytes; consumers must not re-serialise.',
  { b: pretty, sig: signedHeader(SECRETS.current, NOW, pretty), expect: ok('evt_0002') },
);

add(
  'reject_signature_over_reserialised_body',
  'Signature computed over the compact form of the same JSON must not verify the pretty-printed bytes.',
  {
    b: pretty,
    sig: signedHeader(SECRETS.current, NOW, JSON.stringify(JSON.parse(pretty))),
    expect: fail('signature_mismatch'),
  },
);
add('reject_tampered_body', 'One byte of the body changed after signing.', {
  b: A.replace('"pool_id":7', '"pool_id":8'),
  sig: goodSig,
  expect: fail('signature_mismatch'),
});
add('reject_wrong_secret', 'Signed with a secret the consumer does not hold.', {
  b: A,
  sig: signedHeader(SECRETS.retired, NOW, A),
  expect: fail('signature_mismatch'),
});
add('reject_timestamp_not_bound_to_signature', 'Signature for t=NOW replayed with a different t.', {
  b: A,
  sig: header(NOW + 10, hexOf(SECRETS.current, NOW)),
  expect: fail('signature_mismatch'),
});

// --- clock skew -------------------------------------------------------------
add('reject_timestamp_too_old', 'Timestamp 301s in the past with a tolerance of 300s.', {
  b: A,
  sig: signedHeader(SECRETS.current, NOW - 301, A),
  expect: fail('timestamp_out_of_tolerance'),
});
add('reject_timestamp_too_new', 'Timestamp 301s in the future with a tolerance of 300s.', {
  b: A,
  sig: signedHeader(SECRETS.current, NOW + 301, A),
  expect: fail('timestamp_out_of_tolerance'),
});
add('accept_timestamp_at_past_boundary', 'Exactly 300s old is still accepted.', {
  b: A,
  sig: signedHeader(SECRETS.current, NOW - 300, A),
  expect: ok('evt_0001'),
});
add('accept_timestamp_at_future_boundary', 'Exactly 300s ahead is still accepted.', {
  b: A,
  sig: signedHeader(SECRETS.current, NOW + 300, A),
  expect: ok('evt_0001'),
});
add(
  'timestamp_checked_before_signature',
  'A stale timestamp with a bad signature reports the timestamp, so skew is diagnosable.',
  {
    b: A,
    sig: header(NOW - 1000, 'a'.repeat(64)),
    expect: fail('timestamp_out_of_tolerance'),
  },
);

// --- key rotation -----------------------------------------------------------
add('rotation_current_secret', 'Sender already uses the new secret.', {
  secrets: ['current', 'previous'],
  b: A,
  sig: signedHeader(SECRETS.current, NOW, A),
  expect: ok('evt_0001'),
});
add('rotation_previous_secret_still_accepted', 'Sender not switched yet; old secret still listed.', {
  secrets: ['current', 'previous'],
  b: A,
  sig: signedHeader(SECRETS.previous, NOW, A),
  expect: ok('evt_0001'),
});
add('rotation_dual_signature_header', 'Sender signs with both; consumer only knows the new one.', {
  secrets: ['current'],
  b: A,
  sig: header(NOW, hexOf(SECRETS.previous), hexOf(SECRETS.current)),
  expect: ok('evt_0001'),
});
add('rotation_one_bad_one_good_signature', 'A bogus v1 next to a valid one is accepted.', {
  b: A,
  sig: header(NOW, 'b'.repeat(64), hexOf(SECRETS.current)),
  expect: ok('evt_0001'),
});
add('rotation_retired_secret_rejected', 'Old secret removed from the consumer list.', {
  secrets: ['current'],
  b: A,
  sig: signedHeader(SECRETS.previous, NOW, A),
  expect: fail('signature_mismatch'),
});

// --- header shape -----------------------------------------------------------
const good = hexOf(SECRETS.current);
add('reject_missing_header', 'No signature header at all.', {
  b: A,
  sig: null,
  expect: fail('missing_signature'),
});
add('reject_empty_header', 'Header present but empty.', {
  b: A,
  sig: '',
  expect: fail('missing_signature'),
});
add('reject_header_without_timestamp', 'No t= entry.', {
  b: A,
  sig: `v1=${good}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_without_signature', 'No v1= entry.', {
  b: A,
  sig: `t=${NOW}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_non_numeric_timestamp', 't is not digits.', {
  b: A,
  sig: `t=abc,v1=${good}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_negative_timestamp', 't has a sign.', {
  b: A,
  sig: `t=-${NOW},v1=${good}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_duplicate_timestamp', 'Two t= entries are ambiguous.', {
  b: A,
  sig: `t=${NOW},t=${NOW},v1=${good}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_non_hex_signature', 'v1 contains non-hex characters.', {
  b: A,
  sig: `t=${NOW},v1=${'z'.repeat(64)}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_short_signature', 'v1 is not 64 hex characters.', {
  b: A,
  sig: `t=${NOW},v1=${good.slice(0, 62)}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_entry_without_equals', 'A bare token between entries.', {
  b: A,
  sig: `t=${NOW},garbage,v1=${good}`,
  expect: fail('malformed_signature_header'),
});
add('reject_header_too_many_signatures', 'More than 8 v1 entries.', {
  b: A,
  sig: header(NOW, ...Array.from({ length: 9 }, () => good)),
  expect: fail('malformed_signature_header'),
});
add('accept_header_unknown_scheme_ignored', 'Unknown keys (future schemes) are skipped.', {
  b: A,
  sig: `t=${NOW},v0=deadbeef,v1=${good}`,
  expect: ok('evt_0001'),
});
add('accept_header_whitespace_after_comma', 'Optional spaces around entries.', {
  b: A,
  sig: `t=${NOW}, v1=${good}`,
  expect: ok('evt_0001'),
});

// --- envelope shape (all validly signed) -------------------------------------
const badEnvelope = (name, description, raw) =>
  add(name, description, {
    b: raw,
    sig: signedHeader(SECRETS.current, NOW, raw),
    expect: fail('malformed_envelope'),
  });
badEnvelope('reject_envelope_not_json', 'Signed bytes are not JSON.', 'not json');
badEnvelope('reject_envelope_not_object', 'Top level is an array.', '[1,2,3]');
badEnvelope('reject_envelope_missing_id', 'No id.', JSON.stringify({ type: 'x', created_at: 't', data: {} }));
badEnvelope(
  'reject_envelope_empty_id',
  'Empty id would defeat replay protection.',
  envelope('', {}),
);
badEnvelope('reject_envelope_numeric_id', 'id must be a string.', envelope('x', { id: 12 }));
badEnvelope('reject_envelope_missing_type', 'No type.', JSON.stringify({ id: 'e', created_at: 't', data: {} }));
badEnvelope('reject_envelope_missing_created_at', 'No created_at.', JSON.stringify({ id: 'e', type: 'x', data: {} }));
badEnvelope('reject_envelope_data_array', 'data must be an object.', envelope('e1', { data: [] }));
badEnvelope('reject_envelope_data_null', 'data must be an object.', envelope('e2', { data: null }));
{
  const raw = Buffer.concat([
    Buffer.from('{"id":"e3","type":"x","created_at":"t","data":{"k":"'),
    Buffer.from([0xff, 0xfe]),
    Buffer.from('"}}'),
  ]);
  add('reject_envelope_invalid_utf8', 'Validly signed bytes that are not UTF-8.', {
    b: raw,
    sig: signedHeader(SECRETS.current, NOW, raw),
    expect: fail('malformed_envelope'),
  });
}

// --- replay / duplicate delivery ---------------------------------------------
const step = ({ at = NOW, signedAt = at, b = A, secret = 'current', sig, expect }) => ({
  now: at,
  ...body(b),
  signature_header: sig === undefined ? signedHeader(SECRETS[secret], signedAt, b) : sig,
  expect,
});

const sequences = [
  {
    name: 'replay_identical_delivery_rejected',
    description: 'The exact same request delivered twice inside the window.',
    secrets: [SECRETS.current],
    steps: [
      step({ expect: ok('evt_0001') }),
      { ...step({ expect: fail('replayed_delivery') }), now: NOW + 10 },
    ],
  },
  {
    name: 'replay_with_fresh_timestamp_rejected',
    description: 'Same event id re-signed with a newer timestamp is still a duplicate.',
    secrets: [SECRETS.current],
    steps: [
      step({ expect: ok('evt_0001') }),
      step({ at: NOW + 60, expect: fail('replayed_delivery') }),
    ],
  },
  {
    name: 'distinct_event_ids_accepted',
    description: 'Different ids are independent deliveries.',
    secrets: [SECRETS.current],
    steps: [
      step({ b: envelope('evt_a'), expect: ok('evt_a') }),
      step({ b: envelope('evt_b'), expect: ok('evt_b') }),
    ],
  },
  {
    name: 'failed_verification_does_not_consume_id',
    description: 'A forged request must not poison the guard against the real delivery.',
    secrets: [SECRETS.current],
    steps: [
      step({ sig: header(NOW, 'c'.repeat(64)), expect: fail('signature_mismatch') }),
      step({ expect: ok('evt_0001') }),
    ],
  },
  {
    name: 'release_allows_sender_retry',
    description: 'After the handler fails and releases the id, the sender retry is accepted.',
    secrets: [SECRETS.current],
    steps: [
      step({ expect: ok('evt_0001') }),
      { action: 'release', id: 'evt_0001' },
      step({ at: NOW + 30, expect: ok('evt_0001') }),
    ],
  },
  {
    name: 'captured_request_rejected_after_window',
    description: 'Replaying the old request after the tolerance window fails the timestamp check.',
    secrets: [SECRETS.current],
    steps: [
      step({ expect: ok('evt_0001') }),
      step({ at: NOW + TOLERANCE + 1, signedAt: NOW, expect: fail('timestamp_out_of_tolerance') }),
    ],
  },
  {
    name: 'guard_entry_expires_with_window',
    description: 'Once the window has passed, a newly signed delivery of the same id is accepted.',
    secrets: [SECRETS.current],
    steps: [
      step({ expect: ok('evt_0001') }),
      step({ at: NOW + 700, expect: ok('evt_0001') }),
    ],
  },
];

const fixtures = {
  version: 1,
  description:
    'PrediFi webhook conformance vectors. Regenerate with `node sdk/webhook-conformance/generate.mjs`.',
  header: 'X-Predifi-Signature',
  algorithm: 'HMAC-SHA256 over "<t>." + raw body bytes; header "t=<unix>,v1=<hex>[,v1=<hex>]"',
  tolerance_seconds: TOLERANCE,
  cases,
  sequences,
};

const rendered = `${JSON.stringify(fixtures, null, 2)}\n`;
if (process.argv.includes('--check')) {
  let current = '';
  try {
    current = readFileSync(outPath, 'utf8');
  } catch {
    // fall through to the mismatch message
  }
  if (current !== rendered) {
    console.error('fixtures/v1.json is stale; run `node sdk/webhook-conformance/generate.mjs`');
    process.exit(1);
  }
  console.log(`fixtures/v1.json is up to date (${cases.length} cases, ${sequences.length} sequences)`);
} else {
  writeFileSync(outPath, rendered);
  console.log(`wrote ${outPath} (${cases.length} cases, ${sequences.length} sequences)`);
}
