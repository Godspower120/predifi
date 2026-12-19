import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  CHANGELOG_FORMAT,
  MIGRATION_GUIDES,
  SCHEMA_VERSION,
  diffSpecs,
  main,
  renderChangelog,
} from '../scripts/generate-api-changelog.mjs';

function baseSpec() {
  return {
    openapi: '3.1.0',
    info: { title: 'PrediFi API', version: '1.0.0' },
    paths: {
      '/api/v1/pools': {
        get: {
          operationId: 'list_pools',
          parameters: [
            {
              name: 'limit',
              in: 'query',
              required: false,
              schema: { type: 'integer', maximum: 100 },
            },
          ],
          responses: {
            200: {
              description: 'ok',
              content: {
                'application/json': {
                  schema: { type: 'array', items: { $ref: '#/components/schemas/Pool' } },
                },
              },
            },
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
        post: {
          operationId: 'create_pool',
          requestBody: {
            required: true,
            content: {
              'application/json': {
                schema: { $ref: '#/components/schemas/CreatePoolRequest' },
              },
            },
          },
          responses: {
            201: {
              description: 'created',
              content: {
                'application/json': {
                  schema: { $ref: '#/components/schemas/Pool' },
                },
              },
            },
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
      '/api/v1/old': {
        get: {
          operationId: 'old_operation',
          responses: { 200: { description: 'ok' } },
        },
      },
    },
    components: {
      schemas: {
        Pool: {
          type: 'object',
          required: ['id'],
          properties: {
            id: { type: 'string' },
            limit: { type: 'integer', maximum: 100 },
          },
        },
        CreatePoolRequest: {
          type: 'object',
          required: ['name'],
          properties: {
            name: { type: 'string' },
            amount: { type: 'integer' },
          },
        },
        ErrorResponse: {
          type: 'object',
          required: ['status', 'error'],
          properties: {
            status: { type: 'string', enum: ['error'] },
            error: {
              type: 'object',
              required: ['code'],
              properties: {
                code: { type: 'string', enum: ['INVALID_INPUT', 'NOT_FOUND'] },
              },
            },
          },
        },
      },
    },
  };
}

function changedSpec() {
  const spec = baseSpec();
  delete spec.paths['/api/v1/old'];
  spec.paths['/api/v1/new'] = {
    post: {
      operationId: 'new_operation',
      responses: { 201: { description: 'created' } },
    },
  };
  const get = spec.paths['/api/v1/pools'].get;
  get.parameters[0].schema.maximum = 50;
  get.parameters.push({
    name: 'sort',
    in: 'query',
    required: true,
    schema: { type: 'string' },
  });
  delete get.responses['400'];
  const post = spec.paths['/api/v1/pools'].post;
  post.responses['422'] = {
    description: 'unprocessable',
    content: {
      'application/json': { schema: { $ref: '#/components/schemas/ErrorResponse' } },
    },
  };
  const request = spec.components.schemas.CreatePoolRequest;
  request.required.push('tag');
  request.properties.tag = { type: 'string' };
  request.properties.note = { type: 'string' };
  request.properties.amount = { type: 'string' };
  const pool = spec.components.schemas.Pool;
  pool.required.push('name');
  pool.properties.name = { type: 'string' };
  pool.properties.limit.maximum = 50;
  const error = spec.components.schemas.ErrorResponse;
  const codes = error.properties.error.properties.code.enum;
  codes.splice(codes.indexOf('NOT_FOUND'), 1);
  codes.push('CONFLICT');
  spec.components.schemas.NewThing = { type: 'object', properties: { id: { type: 'string' } } };
  return spec;
}

function findChange(changes, predicate) {
  const found = changes.filter(predicate);
  assert.equal(found.length, 1, `expected exactly one matching change, got ${found.length}`);
  return found[0];
}

function reverseKeys(value) {
  if (Array.isArray(value)) return value.map(reverseKeys);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).reverse()) out[key] = reverseKeys(value[key]);
    return out;
  }
  return value;
}

describe('API changelog generator', () => {
  it('classifies added and removed routes', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());
    const removed = findChange(changelog.changes, (c) => c.kind === 'operation_removed');
    assert.equal(removed.severity, 'breaking');
    assert.equal(removed.path, '/api/v1/old');
    assert.equal(removed.method, 'GET');

    const added = findChange(changelog.changes, (c) => c.kind === 'operation_added');
    assert.equal(added.severity, 'compatible');
    assert.equal(added.path, '/api/v1/new');
    assert.equal(added.method, 'POST');
  });

  it('reports request field removals, additions and type changes as breaking', () => {
    const spec = changedSpec();
    const request = spec.components.schemas.CreatePoolRequest;
    request.properties.amount = { type: 'string' };
    delete request.properties.name;
    const changelog = diffSpecs(baseSpec(), spec);

    const typeChange = findChange(
      changelog.changes,
      (c) => c.kind === 'type_changed' && c.component === 'CreatePoolRequest'
    );
    assert.equal(typeChange.severity, 'breaking');
    assert.equal(typeChange.field, 'properties.amount');

    const addedRequired = findChange(
      changelog.changes,
      (c) => c.kind === 'field_added' && c.field === 'properties.tag'
    );
    assert.equal(addedRequired.severity, 'breaking');

    const removed = findChange(
      changelog.changes,
      (c) => c.kind === 'field_removed' && c.component === 'CreatePoolRequest'
    );
    assert.equal(removed.severity, 'breaking');
    assert.equal(removed.field, 'properties.name');
  });

  it('treats optional request field additions as compatible', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());
    const note = findChange(
      changelog.changes,
      (c) => c.kind === 'field_added' && c.field === 'properties.note'
    );
    assert.equal(note.severity, 'compatible');
  });

  it('treats response field additions and loosened response validation as compatible', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());
    const name = findChange(
      changelog.changes,
      (c) => c.kind === 'field_added' && c.component === 'Pool' && c.field === 'properties.name'
    );
    assert.equal(name.severity, 'compatible');

    const tightened = findChange(
      changelog.changes,
      (c) => c.kind === 'validation_tightened' && c.component === 'Pool'
    );
    assert.equal(tightened.severity, 'compatible');
    assert.equal(tightened.field, 'properties.limit');
    assert.equal(tightened.constraint, 'maximum');
  });

  it('reports tightened request validation and required parameters as breaking', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());
    const tightened = findChange(
      changelog.changes,
      (c) => c.kind === 'validation_tightened' && c.location === 'parameter:query:limit'
    );
    assert.equal(tightened.severity, 'breaking');

    const required = findChange(changelog.changes, (c) => c.kind === 'parameter_added');
    assert.equal(required.severity, 'breaking');
    assert.equal(required.location, 'parameter:query:sort');
  });

  it('reports error response and error code changes', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());

    const added = findChange(
      changelog.changes,
      (c) => c.kind === 'response_added' && c.location === 'response:422'
    );
    assert.equal(added.category, 'error');
    assert.equal(added.severity, 'compatible');

    const removed = findChange(
      changelog.changes,
      (c) => c.kind === 'response_removed' && c.location === 'response:400'
    );
    assert.equal(removed.category, 'error');
    assert.equal(removed.severity, 'breaking');

    const removedCode = findChange(
      changelog.changes,
      (c) => c.kind === 'enum_value_removed' && c.component === 'ErrorResponse'
    );
    assert.equal(removedCode.category, 'error');
    assert.equal(removedCode.severity, 'breaking');
    assert.equal(removedCode.value, 'NOT_FOUND');

    const addedCode = findChange(
      changelog.changes,
      (c) => c.kind === 'enum_value_added' && c.component === 'ErrorResponse'
    );
    assert.equal(addedCode.category, 'error');
    assert.equal(addedCode.severity, 'compatible');
    assert.equal(addedCode.value, 'CONFLICT');
  });

  it('attributes shared schema changes to the operations that use them', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());
    const requestType = findChange(
      changelog.changes,
      (c) => c.kind === 'type_changed' && c.component === 'CreatePoolRequest'
    );
    assert.deepEqual(requestType.affected_operations, [
      { method: 'POST', path: '/api/v1/pools' },
    ]);

    const responseField = findChange(
      changelog.changes,
      (c) => c.kind === 'field_added' && c.component === 'Pool'
    );
    assert.deepEqual(responseField.affected_operations, [
      { method: 'GET', path: '/api/v1/pools' },
      { method: 'POST', path: '/api/v1/pools' },
    ]);
  });

  it('treats removed request constraints as compatible and added constraints as breaking', () => {
    const before = {
      openapi: '3.1.0',
      info: { title: 'PrediFi API', version: '1.0.0' },
      paths: {
        '/api/v1/things': {
          post: {
            requestBody: {
              required: true,
              content: {
                'application/json': { schema: { $ref: '#/components/schemas/Thing' } },
              },
            },
            responses: { 200: { description: 'ok' } },
          },
        },
      },
      components: {
        schemas: {
          Thing: {
            type: 'object',
            properties: {
              name: { type: 'string', maxLength: 10, pattern: '^[a-z]+$' },
            },
          },
        },
      },
    };

    const relaxedSpec = structuredClone(before);
    relaxedSpec.components.schemas.Thing.properties.name = { type: 'string' };
    const relaxed = diffSpecs(before, relaxedSpec);
    const relaxedChanges = relaxed.changes.filter((c) => c.kind === 'validation_relaxed');
    assert.equal(relaxedChanges.length, 2);
    for (const change of relaxedChanges) assert.equal(change.severity, 'compatible');

    const tightenedSpec = structuredClone(relaxedSpec);
    tightenedSpec.components.schemas.Thing.properties.name.pattern = '^[0-9]+$';
    const tightened = diffSpecs(relaxedSpec, tightenedSpec);
    const tightenedChange = findChange(tightened.changes, (c) => c.kind === 'validation_tightened');
    assert.equal(tightenedChange.severity, 'breaking');
    assert.equal(tightenedChange.constraint, 'pattern');
  });

  it('reports a request schema reference change as breaking', () => {
    const before = {
      openapi: '3.1.0',
      info: { title: 'PrediFi API', version: '1.0.0' },
      paths: {
        '/api/v1/things': {
          post: {
            requestBody: {
              required: true,
              content: {
                'application/json': { schema: { $ref: '#/components/schemas/Thing' } },
              },
            },
            responses: { 200: { description: 'ok' } },
          },
        },
      },
      components: {
        schemas: {
          Thing: { type: 'object', properties: { id: { type: 'string' } } },
        },
      },
    };
    const after = structuredClone(before);
    after.paths['/api/v1/things'].post.requestBody.content['application/json'].schema = {
      type: 'object',
      properties: { id: { type: 'string' }, name: { type: 'string' } },
    };
    const changelog = diffSpecs(before, after);
    const change = findChange(changelog.changes, (c) => c.kind === 'schema_reference_changed');
    assert.equal(change.severity, 'breaking');
    assert.equal(change.location, 'requestBody:application/json');
  });

  it('links every change to a stable migration guide', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());
    assert.ok(changelog.changes.length > 0);
    for (const change of changelog.changes) {
      assert.equal(typeof change.id, 'string');
      assert.ok(change.id.length > 0);
      assert.equal(typeof change.migration.guide_id, 'string');
      assert.ok(MIGRATION_GUIDES[change.migration.guide_id], change.migration.guide_id);
      assert.equal(change.migration.url, MIGRATION_GUIDES[change.migration.guide_id].url);
      assert.ok(change.migration.url.startsWith('docs/API_CHANGELOG.md#'));
      assert.ok(change.migration.summary.length > 0);
    }
  });

  it('emits a versioned envelope with summary counts', () => {
    const changelog = diffSpecs(baseSpec(), changedSpec());
    assert.equal(changelog.schema_version, SCHEMA_VERSION);
    assert.equal(changelog.format, CHANGELOG_FORMAT);
    assert.equal(changelog.from.version, '1.0.0');
    assert.equal(changelog.to.version, '1.0.0');
    assert.equal(changelog.summary.total, changelog.changes.length);
    assert.equal(changelog.summary.breaking + changelog.summary.compatible, changelog.changes.length);
    const counted = Object.values(changelog.summary.by_kind).reduce((sum, n) => sum + n, 0);
    assert.equal(counted, changelog.changes.length);
  });

  it('is deterministic regardless of input key order', () => {
    const before = baseSpec();
    const after = changedSpec();
    const first = renderChangelog(diffSpecs(before, after));
    const second = renderChangelog(diffSpecs(before, after));
    assert.equal(first, second);

    const shuffled = renderChangelog(diffSpecs(reverseKeys(before), reverseKeys(after)));
    assert.equal(shuffled, first);
  });

  it('reports an API version change as breaking metadata', () => {
    const after = changedSpec();
    after.info.version = '2.0.0';
    const changelog = diffSpecs(baseSpec(), after);
    const version = findChange(changelog.changes, (c) => c.kind === 'api_version_changed');
    assert.equal(version.category, 'metadata');
    assert.equal(version.severity, 'breaking');
    assert.equal(version.before, '1.0.0');
    assert.equal(version.after, '2.0.0');
  });

  it('--check detects stale and current changelogs', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'predifi-changelog-'));
    try {
      const fromPath = path.join(dir, 'from.json');
      const toPath = path.join(dir, 'to.json');
      const outPath = path.join(dir, 'changelog.json');
      fs.writeFileSync(fromPath, JSON.stringify(baseSpec()));
      fs.writeFileSync(toPath, JSON.stringify(changedSpec()));
      const sink = { write() {} };
      const io = { stdout: sink, stderr: sink };

      assert.equal(main(['--from', fromPath, '--to', toPath, '--out', outPath], io), 0);
      assert.ok(fs.existsSync(outPath));
      assert.equal(main(['--from', fromPath, '--to', toPath, '--check', outPath], io), 0);

      fs.writeFileSync(outPath, '{}\n');
      assert.equal(main(['--from', fromPath, '--to', toPath, '--check', outPath], io), 1);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('rejects missing arguments with a usage exit code', () => {
    const sink = { write() {} };
    assert.equal(main([], { stdout: sink, stderr: sink }), 2);
    assert.equal(main(['--unknown'], { stdout: sink, stderr: sink }), 2);
  });
});
