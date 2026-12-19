#!/usr/bin/env node
/**
 * Deterministic, machine-readable API changelog generator (#468).
 *
 * Compares two OpenAPI documents and emits every route, field, validation and
 * error change, each linked to a stable migration guide. The output is a pure
 * function of the two inputs: object keys are sorted, changes are sorted, and
 * no timestamps are embedded, so regenerating the same pair of specs always
 * produces byte-for-byte identical JSON.
 *
 * Usage:
 *   node scripts/generate-api-changelog.mjs \
 *     --from previous-openapi.json --to backend/openapi.json --out api-changelog.json
 *
 *   # Read the baseline straight out of git instead of a file:
 *   node scripts/generate-api-changelog.mjs --from-ref origin/main --to backend/openapi.json
 *
 *   # Fail if a committed changelog is stale (for CI):
 *   node scripts/generate-api-changelog.mjs --from baseline.json --check api-changelog.json
 *
 * Severity follows docs/API_VERSIONING_POLICY.md: additive changes are
 * `compatible`, removals/renames/type-or-meaning changes/tightened validation
 * are `breaking`.
 */

import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

export const SCHEMA_VERSION = 1;
export const CHANGELOG_FORMAT = 'predifi-api-changelog';
export const HTTP_METHODS = ['get', 'put', 'post', 'delete', 'options', 'head', 'patch', 'trace'];

/**
 * Migration guides linked from every change. The ids are the anchors used in
 * docs/API_CHANGELOG.md, so the link is stable even if the policy document is
 * re-organised.
 */
export const MIGRATION_GUIDES = {
  'new-capability': {
    url: 'docs/API_CHANGELOG.md#new-capability',
    summary:
      'Additive changes are backward compatible and may ship inside the current version. No client change is required.',
  },
  'remove-or-rename': {
    url: 'docs/API_CHANGELOG.md#remove-or-rename',
    summary:
      'Removing or renaming a route, field, parameter or error code is breaking. Ship it in a new API version or deprecate the operation with the notice required by docs/API_VERSIONING_POLICY.md.',
  },
  'type-or-meaning-change': {
    url: 'docs/API_CHANGELOG.md#type-or-meaning-change',
    summary:
      'Changing a type, format or schema composition is breaking because generated clients and hand-written parsers expect the old shape.',
  },
  'required-field': {
    url: 'docs/API_CHANGELOG.md#required-field',
    summary:
      'Making a request field or parameter required is breaking. Clients that omitted it before now fail validation.',
  },
  'validation-tightened': {
    url: 'docs/API_CHANGELOG.md#validation-tightened',
    summary:
      'Tightening validation or lowering a documented limit is breaking. Inputs that used to be accepted may now be rejected.',
  },
  deprecation: {
    url: 'docs/API_CHANGELOG.md#deprecation',
    summary:
      'A deprecation is backward compatible but clients should migrate before the sunset date. Add Deprecation, Sunset and Link headers and a release-notes entry.',
  },
};

const GUIDE_FOR_KIND = {
  operation_removed: 'remove-or-rename',
  parameter_removed: 'remove-or-rename',
  request_body_removed: 'remove-or-rename',
  response_removed: 'remove-or-rename',
  field_removed: 'remove-or-rename',
  schema_removed: 'remove-or-rename',
  enum_value_removed: 'remove-or-rename',
  operation_id_changed: 'remove-or-rename',
  security_changed: 'remove-or-rename',
  parameter_serialization_changed: 'type-or-meaning-change',
  type_changed: 'type-or-meaning-change',
  format_changed: 'type-or-meaning-change',
  schema_reference_changed: 'type-or-meaning-change',
  composition_changed: 'type-or-meaning-change',
  items_schema_added: 'type-or-meaning-change',
  items_schema_removed: 'type-or-meaning-change',
  required_added: 'required-field',
  parameter_required_added: 'required-field',
  request_body_required_added: 'required-field',
  validation_tightened: 'validation-tightened',
  nullable_tightened: 'validation-tightened',
  additional_properties_tightened: 'validation-tightened',
  operation_added: 'new-capability',
  parameter_added: 'new-capability',
  parameter_required_removed: 'new-capability',
  request_body_added: 'new-capability',
  request_body_required_removed: 'new-capability',
  response_added: 'new-capability',
  field_added: 'new-capability',
  enum_value_added: 'new-capability',
  schema_added: 'new-capability',
  required_removed: 'new-capability',
  validation_relaxed: 'new-capability',
  nullable_relaxed: 'new-capability',
  additional_properties_relaxed: 'new-capability',
  items_schema_unchanged: 'new-capability',
  deprecated_added: 'deprecation',
  deprecated_removed: 'new-capability',
  api_version_changed: 'type-or-meaning-change',
  request_content_type_added: 'new-capability',
  request_content_type_removed: 'remove-or-rename',
  response_content_type_added: 'new-capability',
  response_content_type_removed: 'remove-or-rename',
  response_header_added: 'new-capability',
  response_header_removed: 'remove-or-rename',
};

const CONSTRAINT_RULES = [
  'minimum',
  'maximum',
  'exclusiveMinimum',
  'exclusiveMaximum',
  'minLength',
  'maxLength',
  'minItems',
  'maxItems',
  'uniqueItems',
  'multipleOf',
  'pattern',
  'minProperties',
  'maxProperties',
  'minContains',
  'maxContains',
  'const',
];

const MAX_SCHEMA_DEPTH = 32;

// ── Canonical JSON ────────────────────────────────────────────────────────────

/** Recursively sort object keys so two equivalent specs render identically. */
export function canonicalize(value) {
  if (Array.isArray(value)) {
    return value.map((item) => canonicalize(item));
  }
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) {
      out[key] = canonicalize(value[key]);
    }
    return out;
  }
  return value;
}

/** Canonical JSON string, used for equality checks and change ids. */
export function canonicalJson(value) {
  return JSON.stringify(canonicalize(value));
}

// ── OpenAPI helpers ───────────────────────────────────────────────────────────

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function schemasOf(spec) {
  return isObject(spec?.components?.schemas) ? spec.components.schemas : {};
}

function schemaNameFromRef(ref) {
  const prefix = '#/components/schemas/';
  if (typeof ref !== 'string' || !ref.startsWith(prefix)) return null;
  const name = ref.slice(prefix.length);
  return name.length > 0 ? name : null;
}

/** Collect every local `$ref` in a value. */
export function collectRefs(value, out = new Set()) {
  if (Array.isArray(value)) {
    for (const item of value) collectRefs(item, out);
    return out;
  }
  if (isObject(value)) {
    for (const [key, child] of Object.entries(value)) {
      if (key === '$ref' && typeof child === 'string') out.add(child);
      else collectRefs(child, out);
    }
  }
  return out;
}

function operationEntries(spec) {
  const entries = [];
  for (const [routePath, item] of Object.entries(spec?.paths ?? {})) {
    if (!isObject(item)) continue;
    for (const method of HTTP_METHODS) {
      const operation = item[method];
      if (!isObject(operation)) continue;
      entries.push({ path: routePath, method, operation, item });
    }
  }
  return entries;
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

function refsInOperation(entry) {
  const refs = new Set();
  for (const param of [
    ...(Array.isArray(entry.item?.parameters) ? entry.item.parameters : []),
    ...(Array.isArray(entry.operation?.parameters) ? entry.operation.parameters : []),
  ]) {
    collectRefs(param, refs);
  }
  collectRefs(entry.operation?.requestBody, refs);
  collectRefs(entry.operation?.responses, refs);
  return refs;
}

function reaches(deps, from, target, seen = new Set()) {
  if (from === target) return true;
  if (seen.has(from)) return false;
  seen.add(from);
  for (const next of deps.get(from) ?? []) {
    if (reaches(deps, next, target, seen)) return true;
  }
  return false;
}

/**
 * For every component schema, the operations that reference it directly or
 * transitively, plus whether it is used in a request or a response.
 */
export function buildComponentUsage(spec) {
  const schemas = schemasOf(spec);
  const deps = new Map();
  for (const [name, schema] of Object.entries(schemas)) {
    const next = new Set();
    for (const ref of collectRefs(schema)) {
      const target = schemaNameFromRef(ref);
      if (target) next.add(target);
    }
    deps.set(name, next);
  }

  const directOps = new Map();
  const directDirections = new Map();
  const record = (map, name, value) => {
    if (!map.has(name)) map.set(name, new Set());
    map.get(name).add(value);
  };

  for (const entry of operationEntries(spec)) {
    const operationKey = `${entry.method.toUpperCase()} ${entry.path}`;
    for (const ref of refsInOperation(entry)) {
      const name = schemaNameFromRef(ref);
      if (!name) continue;
      record(directOps, name, operationKey);
      const isResponseOnly = !isRequestReference(entry, ref);
      record(directDirections, name, isResponseOnly ? 'response' : 'request');
    }
  }

  const affected = new Map();
  const directions = new Map();
  for (const name of Object.keys(schemas)) {
    const operations = new Set(directOps.get(name) ?? []);
    const usedFor = new Set(directDirections.get(name) ?? []);
    for (const other of Object.keys(schemas)) {
      if (other === name) continue;
      if (!reaches(deps, other, name)) continue;
      for (const operation of directOps.get(other) ?? []) operations.add(operation);
      for (const direction of directDirections.get(other) ?? []) usedFor.add(direction);
    }
    affected.set(name, [...operations].sort());
    directions.set(name, usedFor);
  }
  return { affected, directions };
}

function isRequestReference(entry, ref) {
  const inRequests = new Set();
  for (const param of [
    ...(Array.isArray(entry.item?.parameters) ? entry.item.parameters : []),
    ...(Array.isArray(entry.operation?.parameters) ? entry.operation.parameters : []),
  ]) {
    for (const found of collectRefs(param)) inRequests.add(found);
  }
  for (const found of collectRefs(entry.operation?.requestBody)) inRequests.add(found);
  return inRequests.has(ref);
}

function operationKeyToObject(key) {
  const space = key.indexOf(' ');
  return { method: key.slice(0, space), path: key.slice(space + 1) };
}

// ── Change collection ─────────────────────────────────────────────────────────

class ChangeCollector {
  constructor() {
    this.changes = [];
  }

  add(change) {
    this.changes.push(change);
  }

  finalize() {
    const keyOf = (change) =>
      [
        change.category ?? '',
        change.component ?? '',
        change.path ?? '',
        change.method ?? '',
        change.location ?? '',
        change.field ?? '',
        change.constraint ?? '',
        change.kind,
        change.value === undefined ? '' : canonicalJson(change.value),
      ].join('|');

    this.changes.sort((a, b) => {
      const ka = keyOf(a);
      const kb = keyOf(b);
      return ka < kb ? -1 : ka > kb ? 1 : 0;
    });

    const seen = new Map();
    for (const change of this.changes) {
      const base = keyOf(change)
        .split('|')
        .filter((part) => part.length > 0)
        .join(':');
      const count = (seen.get(base) ?? 0) + 1;
      seen.set(base, count);
      change.id = count === 1 ? base : `${base}#${count}`;
      const guideId = GUIDE_FOR_KIND[change.kind] ?? 'new-capability';
      const guide = MIGRATION_GUIDES[guideId];
      change.migration = {
        guide_id: guideId,
        url: guide.url,
        summary: guide.summary,
      };
    }
    return this.changes;
  }
}

function joinPointer(pointer, name) {
  return pointer ? `${pointer}.${name}` : name;
}

function normalizeType(type) {
  if (type === undefined) return null;
  return Array.isArray(type) ? [...type].sort() : type;
}

function numeric(value) {
  return typeof value === 'number' ? value : null;
}

function isTightened(constraint, before, after) {
  if (constraint === 'pattern' || constraint === 'const') {
    if (after === undefined) return false;
    return true;
  }
  if (constraint === 'uniqueItems') {
    return after === true && before !== true;
  }
  if (constraint === 'multipleOf') {
    if (after === undefined) return false;
    if (before === undefined) return true;
    return after !== before;
  }
  if (['minLength', 'minItems', 'minProperties', 'minContains', 'minimum', 'exclusiveMinimum'].includes(constraint)) {
    if (before === undefined) return true;
    if (after === undefined) return false;
    return numeric(after) > numeric(before);
  }
  if (['maxLength', 'maxItems', 'maxProperties', 'maxContains', 'maximum', 'exclusiveMaximum'].includes(constraint)) {
    if (before === undefined) return true;
    if (after === undefined) return false;
    return numeric(after) < numeric(before);
  }
  return true;
}

function tightenedSeverity(tightened, direction) {
  if (!tightened) return 'compatible';
  return direction === 'response' ? 'compatible' : 'breaking';
}

function additionalPropertiesTightened(before, after) {
  if (before === after) return null;
  if (before === false && after !== false) return false;
  if (after === false && before !== false) return true;
  if (isObject(before) && isObject(after)) return null;
  if (isObject(before) || isObject(after)) return true;
  if (before === undefined && after === true) return false;
  if (before === true && after === undefined) return false;
  return true;
}

function diffSchemaNodes(collector, context, fromSchema, toSchema, pointer) {
  if (context.depth > MAX_SCHEMA_DEPTH) return;
  const before = isObject(fromSchema) ? fromSchema : {};
  const after = isObject(toSchema) ? toSchema : {};

  const base = {
    category: context.category,
    component: context.component ?? undefined,
    path: context.path ?? undefined,
    method: context.method ?? undefined,
    location: context.location ?? undefined,
    affected_operations: context.affectedOperations?.length ? context.affectedOperations : undefined,
  };
  const field = pointer || undefined;

  const beforeRef = before.$ref;
  const afterRef = after.$ref;
  if (beforeRef || afterRef) {
    if (beforeRef && afterRef && beforeRef === afterRef) return;
    collector.add({
      ...base,
      kind: 'schema_reference_changed',
      severity: 'breaking',
      field,
      before: beforeRef ?? canonicalize(before),
      after: afterRef ?? canonicalize(after),
    });
    return;
  }

  const beforeType = normalizeType(before.type);
  const afterType = normalizeType(after.type);
  if (canonicalJson(beforeType) !== canonicalJson(afterType)) {
    collector.add({
      ...base,
      kind: 'type_changed',
      severity: 'breaking',
      field,
      before: beforeType,
      after: afterType,
    });
  }

  if ((before.format ?? null) !== (after.format ?? null)) {
    collector.add({
      ...base,
      kind: 'format_changed',
      severity: 'breaking',
      field,
      before: before.format ?? null,
      after: after.format ?? null,
    });
  }

  if (Boolean(before.nullable) !== Boolean(after.nullable)) {
    const tightened = Boolean(before.nullable) && !Boolean(after.nullable);
    collector.add({
      ...base,
      kind: tightened ? 'nullable_tightened' : 'nullable_relaxed',
      severity: tightenedSeverity(tightened, context.direction),
      field,
      before: Boolean(before.nullable),
      after: Boolean(after.nullable),
    });
  }

  const beforeEnum = Array.isArray(before.enum) ? before.enum : null;
  const afterEnum = Array.isArray(after.enum) ? after.enum : null;
  if (beforeEnum || afterEnum) {
    const beforeValues = new Map((beforeEnum ?? []).map((value) => [canonicalJson(value), value]));
    const afterValues = new Map((afterEnum ?? []).map((value) => [canonicalJson(value), value]));
    for (const [key, value] of beforeValues) {
      if (afterValues.has(key)) continue;
      collector.add({
        ...base,
        kind: 'enum_value_removed',
        severity: 'breaking',
        field,
        value,
        before: value,
        after: null,
      });
    }
    for (const [key, value] of afterValues) {
      if (beforeValues.has(key)) continue;
      collector.add({
        ...base,
        kind: 'enum_value_added',
        severity: 'compatible',
        field,
        value,
        before: null,
        after: value,
      });
    }
  }

  for (const constraint of CONSTRAINT_RULES) {
    const beforeValue = before[constraint];
    const afterValue = after[constraint];
    if (beforeValue === undefined && afterValue === undefined) continue;
    if (canonicalJson(beforeValue) === canonicalJson(afterValue)) continue;
    const tightened = isTightened(constraint, beforeValue, afterValue);
    collector.add({
      ...base,
      kind: tightened ? 'validation_tightened' : 'validation_relaxed',
      severity: tightenedSeverity(tightened, context.direction),
      category: tightened ? 'validation' : base.category,
      field,
      constraint,
      before: beforeValue ?? null,
      after: afterValue ?? null,
    });
  }

  const beforeRequired = new Set(Array.isArray(before.required) ? before.required : []);
  const afterRequired = new Set(Array.isArray(after.required) ? after.required : []);
  for (const name of beforeRequired) {
    if (afterRequired.has(name)) continue;
    collector.add({
      ...base,
      kind: 'required_removed',
      severity: 'compatible',
      field: joinPointer(joinPointer(pointer, 'properties'), name),
      before: true,
      after: false,
    });
  }
  const beforeProperties = isObject(before.properties) ? before.properties : {};
  const afterProperties = isObject(after.properties) ? after.properties : {};
  for (const name of afterRequired) {
    if (beforeRequired.has(name)) continue;
    const isNewProperty = !(name in beforeProperties) && name in afterProperties;
    if (isNewProperty) continue;
    const severity = context.direction === 'request' ? 'breaking' : 'compatible';
    collector.add({
      ...base,
      kind: 'required_added',
      severity,
      field: joinPointer(joinPointer(pointer, 'properties'), name),
      before: false,
      after: true,
    });
  }

  for (const name of Object.keys(beforeProperties)) {
    if (name in afterProperties) continue;
    collector.add({
      ...base,
      kind: 'field_removed',
      severity: 'breaking',
      field: joinPointer(joinPointer(pointer, 'properties'), name),
      before: canonicalize(beforeProperties[name]),
      after: null,
    });
  }
  for (const name of Object.keys(afterProperties)) {
    if (name in beforeProperties) {
      diffSchemaNodes(
        collector,
        { ...context, depth: context.depth + 1 },
        beforeProperties[name],
        afterProperties[name],
        joinPointer(joinPointer(pointer, 'properties'), name)
      );
      continue;
    }
    const required = afterRequired.has(name);
    const severity = required && context.direction === 'request' ? 'breaking' : 'compatible';
    collector.add({
      ...base,
      kind: 'field_added',
      severity,
      field: joinPointer(joinPointer(pointer, 'properties'), name),
      before: null,
      after: canonicalize(afterProperties[name]),
    });
  }

  if (before.items || after.items) {
    if (before.items && after.items) {
      diffSchemaNodes(
        collector,
        { ...context, depth: context.depth + 1 },
        before.items,
        after.items,
        joinPointer(pointer, 'items')
      );
    } else if (!before.items && after.items) {
      collector.add({
        ...base,
        kind: 'items_schema_added',
        severity: context.direction === 'request' ? 'breaking' : 'compatible',
        field: joinPointer(pointer, 'items'),
        before: null,
        after: canonicalize(after.items),
      });
    } else {
      collector.add({
        ...base,
        kind: 'items_schema_removed',
        severity: 'breaking',
        field: joinPointer(pointer, 'items'),
        before: canonicalize(before.items),
        after: null,
      });
    }
  }

  if (canonicalJson(before.additionalProperties) !== canonicalJson(after.additionalProperties)) {
    if (isObject(before.additionalProperties) && isObject(after.additionalProperties)) {
      diffSchemaNodes(
        collector,
        { ...context, depth: context.depth + 1 },
        before.additionalProperties,
        after.additionalProperties,
        joinPointer(pointer, 'additionalProperties')
      );
    } else {
      const tightened = additionalPropertiesTightened(
        before.additionalProperties,
        after.additionalProperties
      );
      if (tightened !== null) {
        collector.add({
          ...base,
          kind: tightened ? 'additional_properties_tightened' : 'additional_properties_relaxed',
          severity: tightenedSeverity(tightened, context.direction),
          category: tightened ? 'validation' : base.category,
          field: joinPointer(pointer, 'additionalProperties'),
          before: before.additionalProperties ?? null,
          after: after.additionalProperties ?? null,
        });
      }
    }
  }

  for (const keyword of ['oneOf', 'anyOf', 'allOf']) {
    if (canonicalJson(before[keyword]) === canonicalJson(after[keyword])) continue;
    collector.add({
      ...base,
      kind: 'composition_changed',
      severity: 'breaking',
      field: joinPointer(pointer, keyword),
      before: canonicalize(before[keyword] ?? null),
      after: canonicalize(after[keyword] ?? null),
    });
  }

  if (Boolean(before.deprecated) !== Boolean(after.deprecated)) {
    collector.add({
      ...base,
      kind: after.deprecated ? 'deprecated_added' : 'deprecated_removed',
      severity: 'compatible',
      field,
      before: Boolean(before.deprecated),
      after: Boolean(after.deprecated),
    });
  }
}

// ── Route / operation diff ────────────────────────────────────────────────────

function diffParameters(collector, context, beforeParams, afterParams) {
  for (const [key, param] of beforeParams) {
    if (afterParams.has(key)) continue;
    collector.add({
      path: context.path,
      method: context.method.toUpperCase(),
      category: 'route',
      kind: 'parameter_removed',
      severity: 'breaking',
      location: `parameter:${key}`,
      before: canonicalize(param),
      after: null,
    });
  }
  for (const [key, param] of afterParams) {
    if (!beforeParams.has(key)) {
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category: 'route',
        kind: 'parameter_added',
        severity: param.required ? 'breaking' : 'compatible',
        location: `parameter:${key}`,
        before: null,
        after: canonicalize(param),
      });
      continue;
    }
    const beforeParam = beforeParams.get(key);
    if (Boolean(beforeParam.required) !== Boolean(param.required)) {
      const added = Boolean(param.required);
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category: 'route',
        kind: added ? 'parameter_required_added' : 'parameter_required_removed',
        severity: added ? 'breaking' : 'compatible',
        location: `parameter:${key}`,
        before: Boolean(beforeParam.required),
        after: Boolean(param.required),
      });
    }
    for (const field of ['style', 'explode', 'allowReserved']) {
      if (canonicalJson(beforeParam[field]) === canonicalJson(param[field])) continue;
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category: 'route',
        kind: 'parameter_serialization_changed',
        severity: 'breaking',
        location: `parameter:${key}`,
        field,
        before: beforeParam[field] ?? null,
        after: param[field] ?? null,
      });
    }
    if (Boolean(beforeParam.deprecated) !== Boolean(param.deprecated)) {
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category: 'route',
        kind: param.deprecated ? 'deprecated_added' : 'deprecated_removed',
        severity: 'compatible',
        location: `parameter:${key}`,
        before: Boolean(beforeParam.deprecated),
        after: Boolean(param.deprecated),
      });
    }
    if (!beforeParam.$ref && !param.$ref && (beforeParam.schema || param.schema)) {
      const beforeSchemaRef = beforeParam.schema?.$ref;
      const afterSchemaRef = param.schema?.$ref;
      if (beforeSchemaRef !== afterSchemaRef) {
        collector.add({
          path: context.path,
          method: context.method.toUpperCase(),
          category: 'field',
          kind: 'schema_reference_changed',
          severity: 'breaking',
          location: `parameter:${key}`,
          before: beforeSchemaRef ?? canonicalize(beforeParam.schema ?? null),
          after: afterSchemaRef ?? canonicalize(param.schema ?? null),
        });
      } else if (!beforeSchemaRef && !afterSchemaRef) {
        diffSchemaNodes(
          collector,
          {
            ...context,
            direction: 'request',
            category: 'field',
            location: `parameter:${key}`,
            depth: 0,
          },
          beforeParam.schema,
          param.schema,
          ''
        );
      }
    } else if (beforeParam.$ref !== param.$ref) {
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category: 'field',
        kind: 'schema_reference_changed',
        severity: 'breaking',
        location: `parameter:${key}`,
        before: beforeParam.$ref ?? canonicalize(beforeParam),
        after: param.$ref ?? canonicalize(param),
      });
    }
  }
}

function diffContentTypes(collector, context, beforeContent, afterContent, locationPrefix) {
  const beforeTypes = isObject(beforeContent) ? Object.keys(beforeContent) : [];
  const afterTypes = isObject(afterContent) ? Object.keys(afterContent) : [];
  for (const type of beforeTypes) {
    if (afterTypes.includes(type)) continue;
    collector.add({
      ...context,
      kind: context.request ? 'request_content_type_removed' : 'response_content_type_removed',
      severity: 'breaking',
      location: `${locationPrefix}:${type}`,
      before: type,
      after: null,
    });
  }
  for (const type of afterTypes) {
    if (beforeTypes.includes(type)) continue;
    collector.add({
      ...context,
      kind: context.request ? 'request_content_type_added' : 'response_content_type_added',
      severity: 'compatible',
      location: `${locationPrefix}:${type}`,
      before: null,
      after: type,
    });
  }
  for (const type of afterTypes) {
    if (!beforeTypes.includes(type)) continue;
    const beforeSchema = beforeContent[type]?.schema;
    const afterSchema = afterContent[type]?.schema;
    const beforeRef = beforeSchema?.$ref;
    const afterRef = afterSchema?.$ref;
    if (beforeRef || afterRef) {
      if (beforeRef !== afterRef) {
        collector.add({
          ...context,
          kind: 'schema_reference_changed',
          severity: 'breaking',
          location: `${locationPrefix}:${type}`,
          before: beforeRef ?? canonicalize(beforeSchema ?? null),
          after: afterRef ?? canonicalize(afterSchema ?? null),
        });
      }
      continue;
    }
    diffSchemaNodes(
      collector,
      {
        ...context,
        direction: context.request ? 'request' : 'response',
        category: context.category ?? 'field',
        location: `${locationPrefix}:${type}`,
        depth: 0,
      },
      beforeSchema,
      afterSchema,
      ''
    );
  }
}

function diffRequestBody(collector, context, beforeBody, afterBody) {
  if (!beforeBody && afterBody) {
    collector.add({
      path: context.path,
      method: context.method.toUpperCase(),
      category: 'route',
      kind: 'request_body_added',
      severity: afterBody.required ? 'breaking' : 'compatible',
      location: 'requestBody',
      before: null,
      after: canonicalize(afterBody),
    });
    return;
  }
  if (beforeBody && !afterBody) {
    collector.add({
      path: context.path,
      method: context.method.toUpperCase(),
      category: 'route',
      kind: 'request_body_removed',
      severity: 'breaking',
      location: 'requestBody',
      before: canonicalize(beforeBody),
      after: null,
    });
    return;
  }
  if (!beforeBody || !afterBody) return;

  if (Boolean(beforeBody.required) !== Boolean(afterBody.required)) {
    const added = Boolean(afterBody.required);
    collector.add({
      path: context.path,
      method: context.method.toUpperCase(),
      category: 'route',
      kind: added ? 'request_body_required_added' : 'request_body_required_removed',
      severity: added ? 'breaking' : 'compatible',
      location: 'requestBody',
      before: Boolean(beforeBody.required),
      after: Boolean(afterBody.required),
    });
  }

  diffContentTypes(
    collector,
    {
      path: context.path,
      method: context.method.toUpperCase(),
      category: 'field',
      request: true,
    },
    beforeBody.content,
    afterBody.content,
    'requestBody'
  );
}

function diffResponses(collector, context, beforeResponses, afterResponses) {
  const before = isObject(beforeResponses) ? beforeResponses : {};
  const after = isObject(afterResponses) ? afterResponses : {};
  const statuses = [...new Set([...Object.keys(before), ...Object.keys(after)])].sort();
  for (const status of statuses) {
    const beforeResponse = before[status];
    const afterResponse = after[status];
    const category = /^[45]/.test(status) ? 'error' : 'route';
    if (!beforeResponse && afterResponse) {
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category,
        kind: 'response_added',
        severity: 'compatible',
        location: `response:${status}`,
        before: null,
        after: canonicalize(afterResponse),
      });
      continue;
    }
    if (beforeResponse && !afterResponse) {
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category,
        kind: 'response_removed',
        severity: 'breaking',
        location: `response:${status}`,
        before: canonicalize(beforeResponse),
        after: null,
      });
      continue;
    }
    if (!beforeResponse || !afterResponse) continue;

    diffContentTypes(
      collector,
      {
        path: context.path,
        method: context.method.toUpperCase(),
        category: /^[45]/.test(status) ? 'error' : 'field',
        request: false,
      },
      beforeResponse.content,
      afterResponse.content,
      `response:${status}`
    );

    const beforeHeaders = isObject(beforeResponse.headers) ? beforeResponse.headers : {};
    const afterHeaders = isObject(afterResponse.headers) ? afterResponse.headers : {};
    for (const header of Object.keys(beforeHeaders)) {
      if (header in afterHeaders) continue;
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category,
        kind: 'response_header_removed',
        severity: 'breaking',
        location: `response:${status}`,
        field: `headers.${header}`,
        before: canonicalize(beforeHeaders[header]),
        after: null,
      });
    }
    for (const header of Object.keys(afterHeaders)) {
      if (header in beforeHeaders) continue;
      collector.add({
        path: context.path,
        method: context.method.toUpperCase(),
        category,
        kind: 'response_header_added',
        severity: 'compatible',
        location: `response:${status}`,
        field: `headers.${header}`,
        before: null,
        after: canonicalize(afterHeaders[header]),
      });
    }
  }
}

function diffOperation(collector, beforeItem, afterItem, routePath, method) {
  const beforeOperation = beforeItem?.[method];
  const afterOperation = afterItem?.[method];
  const base = {
    path: routePath,
    method: method.toUpperCase(),
    category: 'route',
  };

  if (!beforeOperation && afterOperation) {
    collector.add({
      ...base,
      kind: 'operation_added',
      severity: 'compatible',
      location: 'operation',
      before: null,
      after: canonicalize(afterOperation),
    });
    return;
  }
  if (beforeOperation && !afterOperation) {
    collector.add({
      ...base,
      kind: 'operation_removed',
      severity: 'breaking',
      location: 'operation',
      before: canonicalize(beforeOperation),
      after: null,
    });
    return;
  }
  if (!beforeOperation || !afterOperation) return;

  if ((beforeOperation.operationId ?? null) !== (afterOperation.operationId ?? null)) {
    collector.add({
      ...base,
      kind: 'operation_id_changed',
      severity: 'breaking',
      location: 'operation',
      before: beforeOperation.operationId ?? null,
      after: afterOperation.operationId ?? null,
    });
  }
  if (canonicalJson(beforeOperation.security) !== canonicalJson(afterOperation.security)) {
    collector.add({
      ...base,
      kind: 'security_changed',
      severity: 'breaking',
      location: 'security',
      before: canonicalize(beforeOperation.security ?? null),
      after: canonicalize(afterOperation.security ?? null),
    });
  }
  if (Boolean(beforeOperation.deprecated) !== Boolean(afterOperation.deprecated)) {
    collector.add({
      ...base,
      kind: afterOperation.deprecated ? 'deprecated_added' : 'deprecated_removed',
      severity: 'compatible',
      location: 'operation',
      before: Boolean(beforeOperation.deprecated),
      after: Boolean(afterOperation.deprecated),
    });
  }

  diffParameters(
    collector,
    { path: routePath, method },
    mergeParameters(beforeItem, beforeOperation),
    mergeParameters(afterItem, afterOperation)
  );
  diffRequestBody(collector, { path: routePath, method }, beforeOperation.requestBody, afterOperation.requestBody);
  diffResponses(collector, { path: routePath, method }, beforeOperation.responses, afterOperation.responses);
}

function diffComponents(collector, beforeSpec, afterSpec) {
  const beforeSchemas = schemasOf(beforeSpec);
  const afterSchemas = schemasOf(afterSpec);
  const beforeUsage = buildComponentUsage(beforeSpec);
  const afterUsage = buildComponentUsage(afterSpec);
  const names = [...new Set([...Object.keys(beforeSchemas), ...Object.keys(afterSchemas)])].sort();

  for (const name of names) {
    const beforeSchema = beforeSchemas[name];
    const afterSchema = afterSchemas[name];
    const category = /error/i.test(name) ? 'error' : 'field';
    const operations = new Set([
      ...(beforeUsage.affected.get(name) ?? []),
      ...(afterUsage.affected.get(name) ?? []),
    ]);
    const affectedOperations = [...operations].sort().map(operationKeyToObject);
    const directions = new Set([
      ...(beforeUsage.directions.get(name) ?? []),
      ...(afterUsage.directions.get(name) ?? []),
    ]);
    const direction = directions.has('request')
      ? 'request'
      : directions.has('response')
        ? 'response'
        : 'component';

    if (beforeSchema && !afterSchema) {
      collector.add({
        component: name,
        category,
        kind: 'schema_removed',
        severity: 'breaking',
        affected_operations: affectedOperations.length ? affectedOperations : undefined,
        before: canonicalize(beforeSchema),
        after: null,
      });
      continue;
    }
    if (!beforeSchema && afterSchema) {
      collector.add({
        component: name,
        category,
        kind: 'schema_added',
        severity: 'compatible',
        affected_operations: affectedOperations.length ? affectedOperations : undefined,
        before: null,
        after: canonicalize(afterSchema),
      });
      continue;
    }
    if (!beforeSchema || !afterSchema) continue;

    diffSchemaNodes(
      collector,
      {
        component: name,
        direction,
        category,
        affectedOperations: affectedOperations.length ? affectedOperations : undefined,
        depth: 0,
      },
      beforeSchema,
      afterSchema,
      ''
    );
  }
}

// ── Public API ────────────────────────────────────────────────────────────────

function specIdentity(spec) {
  return {
    title: spec?.info?.title ?? null,
    version: spec?.info?.version ?? null,
    openapi: spec?.openapi ?? null,
  };
}

function summarize(changes) {
  const byKind = {};
  let breaking = 0;
  let compatible = 0;
  for (const change of changes) {
    byKind[change.kind] = (byKind[change.kind] ?? 0) + 1;
    if (change.severity === 'breaking') breaking += 1;
    else compatible += 1;
  }
  const sortedKinds = {};
  for (const kind of Object.keys(byKind).sort()) sortedKinds[kind] = byKind[kind];
  return {
    total: changes.length,
    breaking,
    compatible,
    by_kind: sortedKinds,
  };
}

/** Diff two parsed OpenAPI documents into a machine-readable changelog. */
export function diffSpecs(beforeSpec, afterSpec) {
  if (!isObject(beforeSpec) || !isObject(afterSpec)) {
    throw new TypeError('diffSpecs expects two parsed OpenAPI objects');
  }
  const collector = new ChangeCollector();

  const beforeVersion = beforeSpec.info?.version ?? null;
  const afterVersion = afterSpec.info?.version ?? null;
  if (beforeVersion !== afterVersion) {
    collector.add({
      category: 'metadata',
      kind: 'api_version_changed',
      severity: 'breaking',
      before: beforeVersion,
      after: afterVersion,
    });
  }

  const paths = [
    ...new Set([...Object.keys(beforeSpec.paths ?? {}), ...Object.keys(afterSpec.paths ?? {})]),
  ].sort();
  for (const routePath of paths) {
    const beforeItem = beforeSpec.paths?.[routePath];
    const afterItem = afterSpec.paths?.[routePath];
    for (const method of HTTP_METHODS) {
      if (!beforeItem?.[method] && !afterItem?.[method]) continue;
      diffOperation(collector, beforeItem, afterItem, routePath, method);
    }
  }

  diffComponents(collector, beforeSpec, afterSpec);

  const changes = collector.finalize();
  return {
    schema_version: SCHEMA_VERSION,
    format: CHANGELOG_FORMAT,
    from: specIdentity(beforeSpec),
    to: specIdentity(afterSpec),
    summary: summarize(changes),
    changes,
  };
}

/** Render a changelog as canonical JSON with a trailing newline. */
export function renderChangelog(changelog) {
  return `${JSON.stringify(canonicalize(changelog), null, 2)}\n`;
}

// ── CLI ───────────────────────────────────────────────────────────────────────

function readSpecFile(filePath) {
  return JSON.parse(fs.readFileSync(filePath, 'utf8'));
}

function readSpecFromGit(ref) {
  const output = execFileSync('git', ['show', `${ref}:backend/openapi.json`], {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  return JSON.parse(output);
}

function parseArgs(argv) {
  const args = { to: 'backend/openapi.json' };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    switch (arg) {
      case '--from':
        args.from = argv[++i];
        break;
      case '--from-ref':
        args.fromRef = argv[++i];
        break;
      case '--to':
        args.to = argv[++i];
        break;
      case '--out':
        args.out = argv[++i];
        break;
      case '--check':
        args.check = argv[++i];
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

function printHelp(stream) {
  stream.write(
    [
      'predifi-api-changelog — deterministic machine-readable API changelog',
      '',
      'USAGE:',
      '  node scripts/generate-api-changelog.mjs --from <spec.json> --to <spec.json> [--out <path>]',
      '  node scripts/generate-api-changelog.mjs --from-ref <git-ref> --to backend/openapi.json',
      '  node scripts/generate-api-changelog.mjs --from <spec.json> --check <changelog.json>',
      '',
      'OPTIONS:',
      '  --from PATH        Baseline OpenAPI JSON (previous release)',
      '  --from-ref REF     Read backend/openapi.json from a git ref instead of --from',
      '  --to PATH          Current OpenAPI JSON (default: backend/openapi.json)',
      '  --out PATH         Write the changelog to PATH (default: stdout)',
      '  --check PATH       Compare regenerated output with PATH; exit 1 if stale',
      '  -h, --help         Show this help',
      '',
    ].join('\n')
  );
}

/** CLI entry point. Returns the process exit code. */
export function main(argv = process.argv.slice(2), io = { stdout: process.stdout, stderr: process.stderr }) {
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

  let beforeSpec;
  try {
    if (args.from) beforeSpec = readSpecFile(args.from);
    else if (args.fromRef) beforeSpec = readSpecFromGit(args.fromRef);
    else {
      io.stderr.write('error: one of --from or --from-ref is required (see --help)\n');
      return 2;
    }
  } catch (error) {
    io.stderr.write(`error: could not read baseline spec: ${error.message}\n`);
    return 2;
  }

  let afterSpec;
  try {
    afterSpec = readSpecFile(args.to);
  } catch (error) {
    io.stderr.write(`error: could not read current spec ${args.to}: ${error.message}\n`);
    return 2;
  }

  let rendered;
  try {
    rendered = renderChangelog(diffSpecs(beforeSpec, afterSpec));
  } catch (error) {
    io.stderr.write(`error: ${error.message}\n`);
    return 2;
  }

  if (args.check) {
    let existing;
    try {
      existing = fs.readFileSync(args.check, 'utf8').replace(/\r\n/g, '\n');
    } catch (error) {
      io.stderr.write(`error: could not read ${args.check}: ${error.message}\n`);
      return 2;
    }
    if (existing !== rendered) {
      io.stderr.write(
        `error: ${args.check} is stale; regenerate it with ` +
          `\`node scripts/generate-api-changelog.mjs --from ... --to ${args.to} --out ${args.check}\`\n`
      );
      return 1;
    }
    io.stdout.write(`${args.check} is up to date.\n`);
    return 0;
  }

  if (args.out) {
    fs.mkdirSync(path.dirname(path.resolve(args.out)), { recursive: true });
    fs.writeFileSync(args.out, rendered);
    io.stderr.write(`wrote API changelog to ${args.out}\n`);
    return 0;
  }

  io.stdout.write(rendered);
  return 0;
}

const invokedDirectly =
  process.argv[1] !== undefined && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (invokedDirectly) {
  process.exitCode = main();
}
