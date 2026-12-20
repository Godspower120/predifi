#!/usr/bin/env node
/**
 * Bounded, deterministic black-box fuzzer for the PrediFi HTTP API (#473).
 *
 * Generates malformed request bodies, query strings, path IDs and metadata
 * from the published OpenAPI document, then checks every response for:
 *
 *   * panics / unhandled errors — a 5xx without the standard error envelope,
 *   * allocation abuse — a response larger than the configured byte budget,
 *   * slow responses — a request that exceeds the duration budget,
 *   * inconsistent error envelopes — a 4xx/5xx body that does not match the
 *     documented `{status:"error", error:{version,code,message,request_id,retryable}}`
 *     envelope.
 *
 * Generation is bounded (case count, value length, nesting depth, array
 * length) and seeded, so a failure can be reproduced exactly. The harness has
 * no third-party dependencies and never writes to the API.
 *
 * Usage:
 *   node scripts/fuzz-api-boundaries.mjs --base-url http://localhost:8080
 *   node scripts/fuzz-api-boundaries.mjs --self-test          # offline, no network
 *   node scripts/fuzz-api-boundaries.mjs --dry-run --out cases.json
 *
 * Never point this at production. Run it against a local or staging
 * deployment with disposable data.
 */

import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const SCHEMA_VERSION = 1;
export const REPORT_FORMAT = 'predifi-api-fuzz-report';
export const HTTP_METHODS = ['get', 'put', 'post', 'delete', 'options', 'head', 'patch', 'trace'];
export const ERROR_ENVELOPE_VERSION = 1;

export const DEFAULT_LIMITS = {
  maxCases: 400,
  maxCasesPerTarget: 10,
  maxValueLength: 2048,
  maxDepth: 8,
  maxArrayLength: 16,
  timeoutMs: 5000,
  maxResponseBytes: 1024 * 1024,
  maxDurationMs: 5000,
};

/**
 * 5xx codes that are expected when the API runs without an optional
 * dependency (for example a database-less test deployment). They are still
 * errors, but they are not evidence of a panic.
 */
export const ALLOWED_SERVICE_UNAVAILABLE_CODES = new Set([
  'DATABASE_UNAVAILABLE',
  'TOKEN_STORE_UNAVAILABLE',
  'SERVICE_UNAVAILABLE',
  'REQUEST_DEADLINE_EXCEEDED',
  'UPSTREAM_UNAVAILABLE',
  'UPSTREAM_TIMEOUT',
]);

const VALID_STELLAR_ADDRESS =
  'GADQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOZPI';

const PATH_MUTATIONS = [
  'empty',
  'space',
  'negative',
  'float',
  'huge',
  'overflow',
  'unicode',
  'nul',
  'traversal',
  'sql',
  'very_long',
  'array_like',
  'object_like',
  'boolean_like',
  'null_like',
  'long_digits',
  'random',
];

const QUERY_MUTATIONS = [
  'empty',
  'space',
  'negative',
  'float',
  'huge',
  'overflow',
  'unicode',
  'nul',
  'traversal',
  'sql',
  'very_long',
  'array_like',
  'object_like',
  'boolean_like',
  'null_like',
  'wildcard',
  'percent',
  'backslash',
  'quotes',
  'long_digits',
  'random',
];

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function schemaNameFromRef(ref) {
  const prefix = '#/components/schemas/';
  if (typeof ref !== 'string' || !ref.startsWith(prefix)) return null;
  const name = ref.slice(prefix.length);
  return name.length > 0 ? name : null;
}

function resolveSchema(spec, schema, seen = new Set()) {
  if (!isObject(schema)) return null;
  if (typeof schema.$ref === 'string') {
    const name = schemaNameFromRef(schema.$ref);
    if (!name || seen.has(name)) return null;
    seen.add(name);
    return resolveSchema(spec, spec?.components?.schemas?.[name], seen);
  }
  return schema;
}

function mergeParameters(item, operation) {
  const merged = new Map();
  for (const param of Array.isArray(item?.parameters) ? item.parameters : []) {
    if (isObject(param) && typeof param.name === 'string') {
      merged.set(`${param.in ?? 'query'}:${param.name}`, param);
    }
  }
  for (const param of Array.isArray(operation?.parameters) ? operation.parameters : []) {
    if (isObject(param) && typeof param.name === 'string') {
      merged.set(`${param.in ?? 'query'}:${param.name}`, param);
    }
  }
  return merged;
}

function firstContent(requestBody) {
  const content = isObject(requestBody?.content) ? requestBody.content : {};
  if (isObject(content['application/json'])) return ['application/json', content['application/json']];
  const type = Object.keys(content).sort()[0];
  return type ? [type, content[type]] : [null, null];
}

/** Every operation in the spec, with the inputs a fuzzer can mutate. */
export function loadTargets(spec) {
  const targets = [];
  for (const [routePath, item] of Object.entries(spec?.paths ?? {})) {
    if (!isObject(item)) continue;
    for (const method of HTTP_METHODS) {
      const operation = item[method];
      if (!isObject(operation)) continue;
      const params = [...mergeParameters(item, operation).values()];
      const [contentType, media] = firstContent(operation.requestBody);
      targets.push({
        method: method.toUpperCase(),
        path: routePath,
        operationId: operation.operationId ?? null,
        pathParams: params.filter((param) => param.in === 'path').map((param) => ({
          name: param.name,
          schema: param.schema ?? null,
        })),
        queryParams: params.filter((param) => param.in === 'query').map((param) => ({
          name: param.name,
          required: Boolean(param.required),
          schema: param.schema ?? null,
        })),
        requestBody: isObject(operation.requestBody)
          ? {
              required: Boolean(operation.requestBody.required),
              contentType,
              schema: media?.schema ?? null,
            }
          : null,
      });
    }
  }
  return targets.sort((a, b) => {
    if (a.method !== b.method) return a.method < b.method ? -1 : 1;
    return a.path < b.path ? -1 : a.path > b.path ? 1 : 0;
  });
}

/** Small, fast, deterministic PRNG (mulberry32). */
export function createRng(seed) {
  let state = seed >>> 0;
  return function next() {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function malformedString(kind, limits, rng) {
  switch (kind) {
    case 'empty':
      return '';
    case 'space':
      return '   ';
    case 'negative':
      return '-1';
    case 'float':
      return '1.5';
    case 'huge':
      return '999999999999999999999999';
    case 'overflow':
      return '9223372036854775808';
    case 'unicode':
      return '💥\u202e';
    case 'nul':
      return '\u0000';
    case 'traversal':
      return '../../etc/passwd';
    case 'sql':
      return "' OR 1=1; --";
    case 'very_long':
      return 'a'.repeat(limits.maxValueLength);
    case 'array_like':
      return '["a","b"]';
    case 'object_like':
      return '{"a":1}';
    case 'boolean_like':
      return 'true';
    case 'null_like':
      return 'null';
    case 'wildcard':
      return '*';
    case 'percent':
      return '%00%0a%s';
    case 'backslash':
      return '\\..\\..\\windows';
    case 'quotes':
      return '"`\'<>';
    case 'long_digits':
      return '9'.repeat(64);
    case 'random': {
      const alphabet = 'abcdefghijklmnopqrstuvwxyz0123456789_-';
      const length = 1 + Math.floor(rng() * 64);
      let out = '';
      for (let i = 0; i < length; i += 1) {
        out += alphabet[Math.floor(rng() * alphabet.length)];
      }
      return out;
    }
    default:
      return 'x';
  }
}

function defaultPathValue(name) {
  if (/address|wallet|account/i.test(name)) return VALID_STELLAR_ADDRESS;
  if (/id$/i.test(name)) return '1';
  return 'test';
}

function defaultQueryValue(schema) {
  const type = Array.isArray(schema?.type) ? schema.type[0] : schema?.type;
  switch (type) {
    case 'integer':
    case 'number':
      return '10';
    case 'boolean':
      return 'true';
    case 'array':
      return 'a';
    default:
      return 'test';
  }
}

function applyPathParams(template, replacements) {
  let out = template;
  for (const [name, value] of Object.entries(replacements)) {
    const encoded = encodeURIComponent(value);
    out = out.split(`{${name}}`).join(encoded);
    out = out.split(`:${name}`).join(encoded);
  }
  return out;
}

function defaultPathReplacements(target) {
  const replacements = {};
  for (const param of target.pathParams) replacements[param.name] = defaultPathValue(param.name);
  return replacements;
}

function sampleValue(schema, spec, limits, depth = 0) {
  if (depth > limits.maxDepth) return null;
  const resolved = resolveSchema(spec, schema);
  if (!resolved) return null;
  if (Array.isArray(resolved.enum) && resolved.enum.length > 0) return resolved.enum[0];
  const type = Array.isArray(resolved.type) ? resolved.type[0] : resolved.type;
  switch (type) {
    case 'string':
      return 'test';
    case 'integer':
      return 1;
    case 'number':
      return 1.5;
    case 'boolean':
      return true;
    case 'array':
      return [sampleValue(resolved.items, spec, limits, depth + 1)];
    case 'object': {
      const out = {};
      const properties = isObject(resolved.properties) ? resolved.properties : {};
      for (const [name, child] of Object.entries(properties)) {
        out[name] = sampleValue(child, spec, limits, depth + 1);
      }
      return out;
    }
    default:
      return 'test';
  }
}

function wrongTypeValue(schema) {
  const type = Array.isArray(schema?.type) ? schema.type[0] : schema?.type;
  switch (type) {
    case 'string':
      return 12345;
    case 'integer':
    case 'number':
      return 'not-a-number';
    case 'boolean':
      return 'not-a-boolean';
    case 'array':
      return 'not-an-array';
    case 'object':
      return 'not-an-object';
    default:
      return [];
  }
}

function deepObject(depth) {
  let out = { value: 'x' };
  for (let i = 0; i < depth; i += 1) out = { child: out };
  return out;
}

function uniqueId(seen, base) {
  let id = base;
  let n = 1;
  while (seen.has(id)) {
    n += 1;
    id = `${base}~${n}`;
  }
  seen.add(id);
  return id;
}

function makeCase(target, kind, label, seen, fields) {
  return {
    id: uniqueId(seen, `${target.method} ${target.path} ${kind} ${label}`),
    kind,
    method: target.method,
    path: fields.path ?? applyPathParams(target.path, defaultPathReplacements(target)),
    query: fields.query ?? [],
    headers: fields.headers ?? {},
    body: fields.body ?? null,
    mutation: fields.mutation,
  };
}

function pathCases(target, limits, rng, seen) {
  const cases = [];
  for (const param of target.pathParams) {
    for (const kind of PATH_MUTATIONS) {
      const value = malformedString(kind, limits, rng);
      const replacements = defaultPathReplacements(target);
      replacements[param.name] = value;
      cases.push(
        makeCase(target, 'path', `${param.name}:${kind}`, seen, {
          path: applyPathParams(target.path, replacements),
          mutation: { kind, location: 'path', parameter: param.name, value },
        })
      );
    }
  }
  return cases;
}

function queryCases(target, limits, rng, seen) {
  const cases = [];
  for (const param of target.queryParams) {
    for (const kind of QUERY_MUTATIONS) {
      const value = malformedString(kind, limits, rng);
      const query = target.queryParams
        .filter((other) => other.required && other.name !== param.name)
        .map((other) => [other.name, defaultQueryValue(other.schema)]);
      query.push([param.name, value]);
      cases.push(
        makeCase(target, 'query', `${param.name}:${kind}`, seen, {
          query,
          mutation: { kind, location: 'query', parameter: param.name, value },
        })
      );
    }
  }

  const first = target.queryParams[0];
  const requiredMissing = target.queryParams.find((param) => param.required);
  if (first) {
    cases.push(
      makeCase(target, 'query', 'repeated', seen, {
        query: [
          [first.name, defaultQueryValue(first.schema)],
          [first.name, 'second'],
        ],
        mutation: { kind: 'repeated', location: 'query', parameter: first.name },
      })
    );
    cases.push(
      makeCase(target, 'query', 'array-syntax', seen, {
        query: [[`${first.name}[]`, 'x']],
        mutation: { kind: 'array_syntax', location: 'query', parameter: first.name },
      })
    );
  }
  if (requiredMissing) {
    cases.push(
      makeCase(target, 'query', `missing:${requiredMissing.name}`, seen, {
        query: target.queryParams
          .filter((param) => param.required && param.name !== requiredMissing.name)
          .map((param) => [param.name, defaultQueryValue(param.schema)]),
        mutation: { kind: 'missing_required', location: 'query', parameter: requiredMissing.name },
      })
    );
  }
  cases.push(
    makeCase(target, 'query', 'unknown', seen, {
      query: [['__fuzz', malformedString('sql', limits, rng)]],
      mutation: { kind: 'unknown_parameter', location: 'query', parameter: '__fuzz' },
    })
  );
  cases.push(
    makeCase(target, 'query', 'empty-name', seen, {
      query: [['', 'x']],
      mutation: { kind: 'empty_name', location: 'query' },
    })
  );
  cases.push(
    makeCase(target, 'query', 'oversized', seen, {
      query: [['__fuzz', 'a'.repeat(limits.maxValueLength)]],
      mutation: { kind: 'oversized_value', location: 'query', parameter: '__fuzz' },
    })
  );
  return cases;
}

function rawBodyCases(target, limits, seen) {
  const bodies = [
    ['empty', ''],
    ['truncated-object', '{'],
    ['truncated-array', '[1,2'],
    ['null', 'null'],
    ['string', '"x"'],
    ['number', '1'],
    ['boolean', 'true'],
    ['empty-array', '[]'],
    ['empty-object', '{}'],
    ['prototype-pollution', '{"__proto__":{"polluted":true}}'],
    ['duplicate-keys', '{"a":1,"a":2}'],
    ['deeply-nested', JSON.stringify(deepObject(limits.maxDepth + 2))],
    ['oversized-string', JSON.stringify({ value: 'a'.repeat(limits.maxValueLength) })],
    [
      'oversized-array',
      JSON.stringify(Array.from({ length: limits.maxArrayLength + 4 }, () => 1)),
    ],
    ['unicode', JSON.stringify({ value: '💥\u202e' })],
    ['nul', '{"value":"\u0000"}'],
    ['invalid-utf8-like', '{"value":"\\xff"}'],
  ];
  return bodies.map(([kind, body]) =>
    makeCase(target, 'body', `raw:${kind}`, seen, {
      headers: { 'content-type': 'application/json' },
      body,
      mutation: { kind: `raw_${kind}`, location: 'body' },
    })
  );
}

function structuredBodyCases(target, limits, seen) {
  const spec = target.spec;
  const schema = resolveSchema(spec, target.requestBody?.schema);
  const cases = [];
  const properties = isObject(schema?.properties) ? schema.properties : {};
  const required = new Set(Array.isArray(schema?.required) ? schema.required : []);
  const sample = sampleValue(schema, spec, limits);

  cases.push(
    makeCase(target, 'body', 'missing-required', seen, {
      headers: { 'content-type': 'application/json' },
      body: '{}',
      mutation: { kind: 'missing_required', location: 'body' },
    })
  );

  for (const [name, property] of Object.entries(properties).slice(0, 6)) {
    cases.push(
      makeCase(target, 'body', `wrong-type:${name}`, seen, {
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ [name]: wrongTypeValue(property) }),
        mutation: { kind: 'wrong_type', location: 'body', parameter: name },
      })
    );
    if (required.has(name)) {
      const without = { ...sample };
      delete without[name];
      cases.push(
        makeCase(target, 'body', `omit-required:${name}`, seen, {
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify(without),
          mutation: { kind: 'missing_required', location: 'body', parameter: name },
        })
      );
    }
  }

  cases.push(
    makeCase(target, 'body', 'extra-fields', seen, {
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ ...sample, __extra: { nested: true } }),
      mutation: { kind: 'extra_fields', location: 'body' },
    })
  );
  cases.push(
    makeCase(target, 'body', 'array-instead-of-object', seen, {
      headers: { 'content-type': 'application/json' },
      body: '[]',
      mutation: { kind: 'wrong_container', location: 'body' },
    })
  );
  cases.push(
    makeCase(target, 'body', 'wrong-content-type', seen, {
      headers: { 'content-type': 'text/plain' },
      body: JSON.stringify(sample ?? {}),
      mutation: { kind: 'wrong_content_type', location: 'headers' },
    })
  );
  cases.push(
    makeCase(target, 'body', 'missing-content-type', seen, {
      headers: {},
      body: JSON.stringify(sample ?? {}),
      mutation: { kind: 'missing_content_type', location: 'headers' },
    })
  );
  if (!target.requestBody?.required) {
    cases.push(
      makeCase(target, 'body', 'optional-omitted', seen, {
        headers: {},
        body: null,
        mutation: { kind: 'omitted_optional_body', location: 'body' },
      })
    );
  }
  return cases;
}

function metadataCases(target, limits, seen) {
  const cases = [];
  const longKey = 'a'.repeat(limits.maxValueLength);
  for (const [kind, key] of [
    ['empty', ''],
    ['whitespace', '   '],
    ['oversized', longKey],
    ['sql', "' OR 1=1; --"],
    ['comma-separated', 'key-one,key-two'],
    ['control-free-unicode', 'clef-💥'],
  ]) {
    cases.push(
      makeCase(target, 'metadata', `idempotency-key:${kind}`, seen, {
        headers: { 'idempotency-key': key, 'content-type': 'application/json' },
        body: '{}',
        mutation: { kind: `idempotency_${kind}`, location: 'headers' },
      })
    );
  }
  return cases;
}

function genericCases(target, seen) {
  return [
    makeCase(target, 'generic', 'accept-text', seen, {
      headers: { accept: 'text/plain' },
      mutation: { kind: 'unsupported_accept', location: 'headers' },
    }),
    makeCase(target, 'generic', 'accept-malformed-q', seen, {
      headers: { accept: 'application/json; q=not-a-number' },
      mutation: { kind: 'malformed_accept', location: 'headers' },
    }),
    makeCase(target, 'generic', 'content-type-without-body', seen, {
      headers: { 'content-type': 'application/json' },
      mutation: { kind: 'content_type_without_body', location: 'headers' },
    }),
  ];
}

function interleave(groups) {
  const out = [];
  const longest = Math.max(0, ...groups.map((group) => group.length));
  for (let i = 0; i < longest; i += 1) {
    for (const group of groups) {
      if (i < group.length) out.push(group[i]);
    }
  }
  return out;
}

function takeSpread(items, count, rng) {
  if (items.length <= count) return items;
  const indexed = items.map((item, index) => ({ item, index }));
  for (let i = indexed.length - 1; i > 0; i -= 1) {
    const j = Math.floor(rng() * (i + 1));
    [indexed[i], indexed[j]] = [indexed[j], indexed[i]];
  }
  return indexed
    .slice(0, count)
    .sort((a, b) => a.index - b.index)
    .map((entry) => entry.item);
}

/**
 * Generate a bounded, deterministic set of malformed requests.
 *
 * `targets` may be the result of `loadTargets` or the parsed spec itself.
 */
export function generateCases(targets, options = {}) {
  const limits = { ...DEFAULT_LIMITS, ...(options.limits ?? {}) };
  const seed = options.seed ?? 1;
  const rng = createRng(seed);
  const seen = new Set();
  const spec = options.spec ?? (Array.isArray(targets) ? undefined : targets);
  const resolvedTargets = Array.isArray(targets) ? targets : loadTargets(targets);
  const all = [];

  for (const target of resolvedTargets) {
    const withSpec = { ...target, spec: spec ?? target.spec };
    const pathGroup = pathCases(withSpec, limits, rng, seen);
    const queryGroup = queryCases(withSpec, limits, rng, seen);
    const bodyGroup = withSpec.requestBody
      ? [...rawBodyCases(withSpec, limits, seen), ...structuredBodyCases(withSpec, limits, seen)]
      : [];
    const metadataGroup = ['POST', 'PUT', 'PATCH', 'DELETE'].includes(withSpec.method)
      ? metadataCases(withSpec, limits, seen)
      : [];
    const genericGroup = genericCases(withSpec, seen);
    const pool = interleave([pathGroup, queryGroup, bodyGroup, metadataGroup, genericGroup]);
    all.push(...takeSpread(pool, limits.maxCasesPerTarget, rng));
  }

  return all.slice(0, limits.maxCases);
}

// ── Response checks ───────────────────────────────────────────────────────────

/** Check the documented error envelope. Returns `{ok, problems}`. */
export function checkErrorEnvelope(body) {
  const problems = [];
  if (!isObject(body)) return { ok: false, problems: ['body is not a JSON object'] };
  if (body.status !== 'error') problems.push('status must be "error"');
  if (!isObject(body.error)) return { ok: false, problems: [...problems, 'error must be an object'] };
  const error = body.error;
  if (error.version !== ERROR_ENVELOPE_VERSION) {
    problems.push(`error.version must be ${ERROR_ENVELOPE_VERSION}`);
  }
  if (typeof error.code !== 'string' || error.code.length === 0) {
    problems.push('error.code must be a non-empty string');
  }
  if (typeof error.message !== 'string' || error.message.length === 0) {
    problems.push('error.message must be a non-empty string');
  }
  if (typeof error.request_id !== 'string' || error.request_id.length === 0) {
    problems.push('error.request_id must be a non-empty string');
  }
  if (typeof error.retryable !== 'boolean') {
    problems.push('error.retryable must be a boolean');
  }
  return { ok: problems.length === 0, problems };
}

function headerValue(headers, name) {
  if (!headers) return '';
  const key = Object.keys(headers).find((candidate) => candidate.toLowerCase() === name);
  if (!key) return '';
  const value = headers[key];
  return Array.isArray(value) ? value.join(', ') : String(value);
}

function looksLikeJson(text) {
  if (typeof text !== 'string') return false;
  const trimmed = text.trim();
  return trimmed.startsWith('{') || trimmed.startsWith('[');
}

function tryParseJson(text) {
  if (typeof text !== 'string' || text.length === 0) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

/**
 * Evaluate one response against the fuzz invariants. Returns an array of
 * violations (empty means the response is acceptable).
 */
export function evaluateResponse({
  status,
  headers = {},
  bodyText = '',
  bodyJson,
  durationMs = 0,
  responseBytes,
  limits = DEFAULT_LIMITS,
  allowServiceUnavailable = true,
}) {
  const violations = [];
  const bytes = responseBytes ?? Buffer.byteLength(bodyText ?? '');
  const contentType = headerValue(headers, 'content-type');
  const parsed =
    bodyJson !== undefined
      ? bodyJson
      : /json/i.test(contentType) || looksLikeJson(bodyText)
        ? tryParseJson(bodyText)
        : null;

  if (status >= 500) {
    const envelope = checkErrorEnvelope(parsed);
    const code = envelope.ok ? parsed.error.code : null;
    if (
      allowServiceUnavailable &&
      status === 503 &&
      envelope.ok &&
      ALLOWED_SERVICE_UNAVAILABLE_CODES.has(code)
    ) {
      // Expected when an optional dependency is absent; not a panic.
    } else if (!envelope.ok) {
      violations.push({
        kind: 'panic_or_unhandled_error',
        detail: `HTTP ${status} without the standard error envelope: ${envelope.problems.join('; ')}`,
      });
    } else {
      violations.push({
        kind: 'unexpected_server_error',
        detail: `HTTP ${status} (${code}) returned for malformed input`,
      });
    }
  } else if (status >= 400) {
    const envelope = checkErrorEnvelope(parsed);
    if (!envelope.ok) {
      violations.push({
        kind: 'inconsistent_error_envelope',
        detail: envelope.problems.join('; '),
      });
    }
  }

  if (bytes > limits.maxResponseBytes) {
    violations.push({
      kind: 'response_too_large',
      detail: `${bytes} bytes exceeds the ${limits.maxResponseBytes}-byte budget`,
    });
  }
  if (durationMs > limits.maxDurationMs) {
    violations.push({
      kind: 'response_too_slow',
      detail: `${Math.round(durationMs)}ms exceeds the ${limits.maxDurationMs}ms budget`,
    });
  }
  return violations;
}

// ── Runner ────────────────────────────────────────────────────────────────────

export function buildUrl(baseUrl, caseDef) {
  const base = baseUrl.replace(/\/+$/, '');
  const query = caseDef.query?.length ? `?${new URLSearchParams(caseDef.query).toString()}` : '';
  return `${base}${caseDef.path}${query}`;
}

async function defaultRequest(baseUrl, caseDef, limits) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), limits.timeoutMs);
  const started = performance.now();
  try {
    const response = await fetch(buildUrl(baseUrl, caseDef), {
      method: caseDef.method,
      headers: caseDef.headers,
      body: ['GET', 'HEAD'].includes(caseDef.method) ? undefined : caseDef.body ?? undefined,
      redirect: 'manual',
      signal: controller.signal,
    });
    const text = await response.text();
    const headers = {};
    for (const [name, value] of response.headers.entries()) headers[name] = value;
    return {
      status: response.status,
      headers,
      text,
      durationMs: performance.now() - started,
      bytes: Buffer.byteLength(text),
    };
  } catch (error) {
    const timedOut = error?.name === 'AbortError';
    return {
      status: 0,
      headers: {},
      text: '',
      durationMs: performance.now() - started,
      bytes: 0,
      error: timedOut ? 'timeout' : error?.message ?? 'request failed',
    };
  } finally {
    clearTimeout(timer);
  }
}

function countKinds(violations) {
  const counts = {};
  for (const violation of violations) {
    counts[violation.kind] = (counts[violation.kind] ?? 0) + 1;
  }
  const sorted = {};
  for (const kind of Object.keys(counts).sort()) sorted[kind] = counts[kind];
  return sorted;
}

function sortedStatuses(statuses) {
  const out = {};
  for (const key of Object.keys(statuses).sort((a, b) => Number(a) - Number(b))) {
    out[key] = statuses[key];
  }
  return out;
}

/**
 * Run the fuzzer. `request` can be injected for tests; it receives a case and
 * must resolve to `{status, headers, text, durationMs, bytes, error?}`.
 */
export async function runFuzz({
  spec,
  baseUrl,
  seed = 1,
  limits = {},
  request,
  allowServiceUnavailable = true,
}) {
  const mergedLimits = { ...DEFAULT_LIMITS, ...limits };
  const targets = loadTargets(spec);
  const cases = generateCases(targets, { spec, seed, limits: mergedLimits });
  const requestFn =
    request ?? ((caseDef) => defaultRequest(baseUrl, caseDef, mergedLimits));
  const violations = [];
  const statuses = {};

  for (const caseDef of cases) {
    const result = await requestFn(caseDef);
    statuses[result.status] = (statuses[result.status] ?? 0) + 1;

    if (result.status === 0) {
      violations.push({
        case_id: caseDef.id,
        mutation: caseDef.mutation,
        kind: result.error === 'timeout' ? 'request_timeout' : 'request_failed',
        detail: result.error ?? 'request failed',
      });
      continue;
    }

    const found = evaluateResponse({
      status: result.status,
      headers: result.headers,
      bodyText: result.text,
      durationMs: result.durationMs,
      responseBytes: result.bytes,
      limits: mergedLimits,
      allowServiceUnavailable,
    });
    for (const violation of found) {
      violations.push({
        case_id: caseDef.id,
        mutation: caseDef.mutation,
        status: result.status,
        duration_ms: Math.round(result.durationMs ?? 0),
        response_bytes: result.bytes,
        ...violation,
      });
    }
  }

  return {
    schema_version: SCHEMA_VERSION,
    format: REPORT_FORMAT,
    seed,
    base_url: baseUrl ?? null,
    limits: mergedLimits,
    summary: {
      cases: cases.length,
      violations: violations.length,
      by_kind: countKinds(violations),
      statuses: sortedStatuses(statuses),
    },
    violations,
  };
}

/** Offline check that generation is bounded, unique and deterministic. */
export function selfTest({ spec, seed = 1, limits = {} } = {}) {
  const mergedLimits = { ...DEFAULT_LIMITS, ...limits };
  const targets = loadTargets(spec);
  const cases = generateCases(targets, { spec, seed, limits: mergedLimits });
  const problems = [];

  if (cases.length > mergedLimits.maxCases) {
    problems.push(`${cases.length} cases exceeds maxCases=${mergedLimits.maxCases}`);
  }
  const ids = new Set();
  for (const caseDef of cases) {
    if (ids.has(caseDef.id)) problems.push(`duplicate case id ${caseDef.id}`);
    ids.add(caseDef.id);
    if (caseDef.path.length > mergedLimits.maxValueLength * 6 + 256) {
      problems.push(`case ${caseDef.id} path is not bounded`);
    }
    if (caseDef.body !== null && caseDef.body.length > mergedLimits.maxValueLength * 4) {
      problems.push(`case ${caseDef.id} body is not bounded`);
    }
    if (caseDef.query.length > 64) {
      problems.push(`case ${caseDef.id} query is not bounded`);
    }
  }

  const again = generateCases(targets, { spec, seed, limits: mergedLimits });
  if (JSON.stringify(cases) !== JSON.stringify(again)) {
    problems.push('case generation is not deterministic');
  }

  return {
    ok: problems.length === 0,
    problems,
    targets: targets.length,
    cases: cases.length,
    limits: mergedLimits,
  };
}

// ── CLI ───────────────────────────────────────────────────────────────────────

function parseArgs(argv) {
  const args = { spec: 'backend/openapi.json', seed: 1 };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    switch (arg) {
      case '--spec':
        args.spec = argv[++i];
        break;
      case '--base-url':
        args.baseUrl = argv[++i];
        break;
      case '--out':
        args.out = argv[++i];
        break;
      case '--seed':
        args.seed = Number(argv[++i]);
        break;
      case '--max-cases':
        args.maxCases = Number(argv[++i]);
        break;
      case '--max-cases-per-target':
        args.maxCasesPerTarget = Number(argv[++i]);
        break;
      case '--max-value-length':
        args.maxValueLength = Number(argv[++i]);
        break;
      case '--timeout-ms':
        args.timeoutMs = Number(argv[++i]);
        break;
      case '--max-response-bytes':
        args.maxResponseBytes = Number(argv[++i]);
        break;
      case '--max-duration-ms':
        args.maxDurationMs = Number(argv[++i]);
        break;
      case '--no-allow-service-unavailable':
        args.allowServiceUnavailable = false;
        break;
      case '--dry-run':
        args.dryRun = true;
        break;
      case '--self-test':
        args.selfTest = true;
        break;
      case '--help':
      case '-h':
        args.help = true;
        break;
      default:
        throw new Error(`unknown argument ${JSON.stringify(arg)} (see --help)`);
    }
  }
  return args;
}

function limitsFromArgs(args) {
  const limits = {};
  for (const key of [
    'maxCases',
    'maxCasesPerTarget',
    'maxValueLength',
    'timeoutMs',
    'maxResponseBytes',
    'maxDurationMs',
  ]) {
    if (Number.isFinite(args[key])) limits[key] = args[key];
  }
  return limits;
}

function printHelp(stream) {
  stream.write(
    [
      'predifi-api-fuzz — bounded black-box fuzzer for API boundaries',
      '',
      'USAGE:',
      '  node scripts/fuzz-api-boundaries.mjs --base-url http://localhost:8080',
      '  node scripts/fuzz-api-boundaries.mjs --self-test',
      '  node scripts/fuzz-api-boundaries.mjs --dry-run --out cases.json',
      '',
      'OPTIONS:',
      '  --spec PATH                 OpenAPI JSON (default: backend/openapi.json)',
      '  --base-url URL              Target API origin (required unless --self-test/--dry-run)',
      '  --out PATH                  Write the JSON report (default: stdout)',
      '  --seed N                    PRNG seed (default: 1)',
      '  --max-cases N               Total case budget (default: 400)',
      '  --max-cases-per-target N    Per-operation case budget (default: 10)',
      '  --max-value-length N        Maximum generated value length (default: 2048)',
      '  --timeout-ms N              Per-request timeout (default: 5000)',
      '  --max-response-bytes N      Response size budget (default: 1048576)',
      '  --max-duration-ms N         Response duration budget (default: 5000)',
      '  --no-allow-service-unavailable  Treat every 5xx as a violation',
      '  --dry-run                   Print generated cases without sending them',
      '  --self-test                 Check generation bounds/determinism offline',
      '  -h, --help                  Show this help',
      '',
      'Never point this at production.',
      '',
    ].join('\n')
  );
}

/** CLI entry point. Returns the process exit code. */
export async function main(
  argv = process.argv.slice(2),
  io = { stdout: process.stdout, stderr: process.stderr }
) {
  let args;
  try {
    args = parseArgs(argv);
  } catch (error) {
    io.stderr.write(`error: ${error.message}\n`);
    return 2;
  }
  if (args.help) {
    printHelp(io.stdout);
    return 0;
  }

  let spec;
  try {
    spec = JSON.parse(fs.readFileSync(args.spec, 'utf8'));
  } catch (error) {
    io.stderr.write(`error: could not read ${args.spec}: ${error.message}\n`);
    return 2;
  }

  const limits = limitsFromArgs(args);

  if (args.selfTest) {
    const result = selfTest({ spec, seed: args.seed, limits });
    io.stdout.write(
      `${JSON.stringify({ ...result, seed: args.seed, format: REPORT_FORMAT }, null, 2)}\n`
    );
    return result.ok ? 0 : 1;
  }

  if (args.dryRun) {
    const cases = generateCases(loadTargets(spec), { spec, seed: args.seed, limits });
    const rendered = `${JSON.stringify({ schema_version: SCHEMA_VERSION, seed: args.seed, cases }, null, 2)}\n`;
    if (args.out) {
      fs.mkdirSync(path.dirname(path.resolve(args.out)), { recursive: true });
      fs.writeFileSync(args.out, rendered);
      io.stderr.write(`wrote ${cases.length} cases to ${args.out}\n`);
    } else {
      io.stdout.write(rendered);
    }
    return 0;
  }

  if (!args.baseUrl) {
    io.stderr.write('error: --base-url is required unless --self-test or --dry-run is used\n');
    return 2;
  }

  const report = await runFuzz({
    spec,
    baseUrl: args.baseUrl,
    seed: args.seed,
    limits,
    allowServiceUnavailable: args.allowServiceUnavailable !== false,
  });
  const rendered = `${JSON.stringify(report, null, 2)}\n`;
  if (args.out) {
    fs.mkdirSync(path.dirname(path.resolve(args.out)), { recursive: true });
    fs.writeFileSync(args.out, rendered);
    io.stderr.write(
      `wrote ${report.summary.cases} cases, ${report.summary.violations} violations to ${args.out}\n`
    );
  } else {
    io.stdout.write(rendered);
  }
  return report.summary.violations === 0 ? 0 : 1;
}

const invokedDirectly =
  process.argv[1] !== undefined && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (invokedDirectly) {
  main().then((code) => {
    process.exitCode = code;
  });
}
