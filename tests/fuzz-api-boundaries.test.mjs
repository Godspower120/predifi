import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  DEFAULT_LIMITS,
  buildUrl,
  checkErrorEnvelope,
  evaluateResponse,
  generateCases,
  loadTargets,
  main,
  runFuzz,
  selfTest,
} from '../scripts/fuzz-api-boundaries.mjs';

function spec() {
  return {
    openapi: '3.1.0',
    info: { title: 'PrediFi API', version: '1.0.0' },
    paths: {
      '/api/v1/pools/{pool_id}': {
        get: {
          operationId: 'get_pool',
          parameters: [
            { name: 'pool_id', in: 'path', required: true, schema: { type: 'integer' } },
            { name: 'limit', in: 'query', required: false, schema: { type: 'integer' } },
          ],
          responses: { 200: { description: 'ok' } },
        },
        patch: {
          operationId: 'update_tags',
          parameters: [
            { name: 'pool_id', in: 'path', required: true, schema: { type: 'integer' } },
          ],
          requestBody: {
            required: true,
            content: {
              'application/json': {
                schema: { $ref: '#/components/schemas/TagsRequest' },
              },
            },
          },
          responses: {
            200: { description: 'ok' },
            400: {
              description: 'bad request',
              content: {
                'application/json': {
                  schema: { $ref: '#/components/schemas/ErrorResponse' },
                },
              },
            },
          },
        },
      },
      '/api/v1/health': {
        get: { operationId: 'health', responses: { 200: { description: 'ok' } } },
      },
    },
    components: {
      schemas: {
        TagsRequest: {
          type: 'object',
          required: ['tags'],
          properties: {
            tags: { type: 'array', items: { type: 'string' } },
            creator: { type: 'string' },
          },
        },
        ErrorResponse: {
          type: 'object',
          properties: {
            status: { type: 'string' },
            error: {
              type: 'object',
              properties: {
                version: { type: 'integer' },
                code: { type: 'string' },
                message: { type: 'string' },
                request_id: { type: 'string' },
                retryable: { type: 'boolean' },
              },
            },
          },
        },
      },
    },
  };
}

function envelope(code = 'INVALID_INPUT') {
  return {
    status: 'error',
    error: {
      version: 1,
      code,
      message: 'request validation failed',
      request_id: 'req-1',
      retryable: false,
    },
  };
}

function response(overrides = {}) {
  const body = overrides.body ?? envelope();
  const text = typeof body === 'string' ? body : JSON.stringify(body);
  return {
    status: 400,
    headers: { 'content-type': 'application/json' },
    text,
    durationMs: 1,
    bytes: Buffer.byteLength(text),
    ...overrides,
    text: overrides.text ?? text,
  };
}

describe('API boundary fuzz harness', () => {
  it('loads operations with path, query and body inputs', () => {
    const targets = loadTargets(spec());
    assert.equal(targets.length, 3);
    const patch = targets.find((t) => t.method === 'PATCH');
    assert.equal(patch.path, '/api/v1/pools/{pool_id}');
    assert.deepEqual(patch.pathParams.map((p) => p.name), ['pool_id']);
    assert.equal(patch.requestBody.required, true);
    assert.equal(patch.requestBody.contentType, 'application/json');
    const get = targets.find((t) => t.method === 'GET' && t.path.includes('pools'));
    assert.deepEqual(get.queryParams.map((p) => p.name), ['limit']);
  });

  it('generates bounded, unique, deterministic cases', () => {
    const document = spec();
    const targets = loadTargets(document);
    const limits = { maxCases: 30, maxCasesPerTarget: 5, maxValueLength: 128 };
    const first = generateCases(targets, { spec: document, seed: 7, limits });
    const second = generateCases(targets, { spec: document, seed: 7, limits });

    assert.equal(JSON.stringify(first), JSON.stringify(second));
    assert.ok(first.length <= limits.maxCases);
    const ids = new Set(first.map((c) => c.id));
    assert.equal(ids.size, first.length);
    for (const caseDef of first) {
      assert.ok(!caseDef.path.includes('{'), `unreplaced path parameter in ${caseDef.id}`);
      if (caseDef.body !== null) {
        assert.ok(caseDef.body.length <= limits.maxValueLength * 4, caseDef.id);
      }
    }
  });

  it('changes the selected cases when the seed changes', () => {
    const document = spec();
    const targets = loadTargets(document);
    const limits = { maxCasesPerTarget: 4 };
    const a = generateCases(targets, { spec: document, seed: 1, limits });
    const b = generateCases(targets, { spec: document, seed: 2, limits });
    assert.notEqual(JSON.stringify(a), JSON.stringify(b));
  });

  it('covers every malformed-input family', () => {
    const document = spec();
    const cases = generateCases(loadTargets(document), {
      spec: document,
      seed: 3,
      limits: { maxCases: 200, maxCasesPerTarget: 20 },
    });
    const locations = new Set(cases.map((c) => c.mutation.location));
    for (const location of ['path', 'query', 'body', 'headers']) {
      assert.ok(locations.has(location), `no ${location} case generated`);
    }
    const bodyKinds = new Set(
      cases.filter((c) => c.mutation.location === 'body').map((c) => c.mutation.kind)
    );
    assert.ok([...bodyKinds].some((kind) => kind.startsWith('raw_')));
    assert.ok(bodyKinds.has('wrong_type') || bodyKinds.has('missing_required'));
  });

  it('builds URLs without losing duplicate query parameters', () => {
    const url = buildUrl('http://localhost:8080/', {
      path: '/api/v1/pools',
      query: [
        ['limit', '1'],
        ['limit', '2'],
        ['q', 'a b'],
      ],
    });
    assert.equal(url, 'http://localhost:8080/api/v1/pools?limit=1&limit=2&q=a+b');
  });

  it('accepts only the documented error envelope', () => {
    assert.equal(checkErrorEnvelope(envelope()).ok, true);
    assert.equal(checkErrorEnvelope(null).ok, false);
    assert.equal(checkErrorEnvelope([]).ok, false);
    assert.equal(checkErrorEnvelope({ status: 'ok' }).ok, false);
    assert.equal(
      checkErrorEnvelope({ status: 'error', error: { version: 2, code: 'X' } }).ok,
      false
    );
    const missing = envelope();
    delete missing.error.request_id;
    const result = checkErrorEnvelope(missing);
    assert.equal(result.ok, false);
    assert.ok(result.problems.some((problem) => problem.includes('request_id')));
  });

  it('accepts 4xx envelopes and expected dependency-unavailable 503s', () => {
    assert.deepEqual(evaluateResponse({ status: 400, headers: { 'content-type': 'application/json' }, bodyText: JSON.stringify(envelope()) }), []);
    assert.deepEqual(
      evaluateResponse({
        status: 503,
        headers: { 'content-type': 'application/json' },
        bodyText: JSON.stringify(envelope('DATABASE_UNAVAILABLE')),
      }),
      []
    );
  });

  it('flags panics, unexpected 5xx, bad envelopes, oversized and slow responses', () => {
    const panic = evaluateResponse({ status: 500, headers: {}, bodyText: '' });
    assert.equal(panic[0].kind, 'panic_or_unhandled_error');

    const unexpected = evaluateResponse({
      status: 500,
      headers: { 'content-type': 'application/json' },
      bodyText: JSON.stringify(envelope('INTERNAL_ERROR')),
    });
    assert.equal(unexpected[0].kind, 'unexpected_server_error');

    const inconsistent = evaluateResponse({
      status: 422,
      headers: { 'content-type': 'application/json' },
      bodyText: '{"message":"no envelope"}',
    });
    assert.equal(inconsistent[0].kind, 'inconsistent_error_envelope');

    const oversized = evaluateResponse({
      status: 400,
      headers: { 'content-type': 'application/json' },
      bodyText: JSON.stringify(envelope()),
      responseBytes: 2048,
      limits: { ...DEFAULT_LIMITS, maxResponseBytes: 1024 },
    });
    assert.equal(oversized[0].kind, 'response_too_large');

    const slow = evaluateResponse({
      status: 400,
      headers: { 'content-type': 'application/json' },
      bodyText: JSON.stringify(envelope()),
      durationMs: 900,
      limits: { ...DEFAULT_LIMITS, maxDurationMs: 500 },
    });
    assert.equal(slow[0].kind, 'response_too_slow');
  });

  it('treats every 5xx as a violation when service-unavailable responses are disallowed', () => {
    const violations = evaluateResponse({
      status: 503,
      headers: { 'content-type': 'application/json' },
      bodyText: JSON.stringify(envelope('DATABASE_UNAVAILABLE')),
      allowServiceUnavailable: false,
    });
    assert.equal(violations[0].kind, 'unexpected_server_error');
  });

  it('runs every generated case through the injected transport', async () => {
    const document = spec();
    const seen = [];
    const report = await runFuzz({
      spec: document,
      seed: 5,
      limits: { maxCases: 12, maxCasesPerTarget: 3 },
      request: async (caseDef) => {
        seen.push(caseDef.id);
        return response();
      },
    });
    assert.equal(report.summary.cases, seen.length);
    assert.equal(report.summary.violations, 0);
    assert.equal(report.summary.statuses['400'], seen.length);
    assert.equal(report.format, 'predifi-api-fuzz-report');
  });

  it('reports server errors and timeouts with the failing case id', async () => {
    const document = spec();
    let call = 0;
    const report = await runFuzz({
      spec: document,
      seed: 5,
      limits: { maxCases: 6, maxCasesPerTarget: 2 },
      request: async () => {
        call += 1;
        if (call === 1) return { status: 500, headers: {}, text: '', durationMs: 2, bytes: 0 };
        if (call === 2) {
          return { status: 0, headers: {}, text: '', durationMs: 10, bytes: 0, error: 'timeout' };
        }
        return response();
      },
    });
    assert.equal(report.summary.violations, 2);
    assert.equal(report.summary.by_kind.panic_or_unhandled_error, 1);
    assert.equal(report.summary.by_kind.request_timeout, 1);
    for (const violation of report.violations) {
      assert.equal(typeof violation.case_id, 'string');
      assert.ok(violation.case_id.length > 0);
    }
  });

  it('self-test passes for the documented API spec shape', () => {
    const result = selfTest({ spec: spec(), seed: 1 });
    assert.equal(result.ok, true, result.problems.join('; '));
    assert.ok(result.cases > 0);
    assert.ok(result.targets >= 3);
  });

  it('CLI self-test and dry-run exit cleanly', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'predifi-fuzz-'));
    try {
      const specPath = path.join(dir, 'openapi.json');
      const outPath = path.join(dir, 'cases.json');
      fs.writeFileSync(specPath, JSON.stringify(spec()));
      const sink = { write() {} };
      const io = { stdout: sink, stderr: sink };
      assert.equal(await main(['--spec', specPath, '--self-test'], io), 0);
      assert.equal(await main(['--spec', specPath, '--dry-run', '--out', outPath], io), 0);
      const written = JSON.parse(fs.readFileSync(outPath, 'utf8'));
      assert.ok(written.cases.length > 0);
      assert.equal(await main(['--spec', specPath], io), 2);
      assert.equal(await main(['--unknown'], io), 2);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
