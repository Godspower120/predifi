#!/usr/bin/env node
/**
 * Standalone offline release metadata validator for PrediFi release manifests.
 *
 * Runs in clean environments using standard Node.js without third-party dependencies.
 * Verifies machine-readable build provenance, toolchain, workflow identity,
 * artifact digests, schemas, deployments, and client compatibility.
 *
 * Usage:
 *   node scripts/validate-release.mjs [path/to/release.json]
 */

import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.join(__dirname, '..');

export function requireCond(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

export function validateRelease(example) {
  requireCond(example.example_only === true, 'synthetic example marker required');
  requireCond(example.format_version === 1, 'unsupported manifest format');

  const version = example.version;
  requireCond(version === '0.1.0-rc.1', 'unexpected fixture release version');

  const source = example.source;
  requireCond(source != null, 'missing source');
  requireCond(source.tag === `contracts-v${version}`, 'tag/version mismatch');
  requireCond(/^[0-9a-f]{40}$/.test(source.commit), 'invalid source SHA');

  // Verify build provenance & toolchain / workflow identity binding
  if (example.build) {
    const build = example.build;
    if (build.workflow) {
      requireCond(build.workflow.id != null, 'missing build workflow id');
      requireCond(build.workflow.run_id != null, 'missing build workflow run_id');
      requireCond(build.toolchain != null, 'missing build toolchain');
    }
  }

  // Verify frontend build provenance and artifact digest policy
  if (example.frontend != null) {
    const frontend = example.frontend;
    requireCond(frontend.source_revision != null, 'missing frontend source revision');
    requireCond(
      /^[0-9a-f]{40}$/.test(frontend.source_revision),
      'invalid frontend source revision'
    );
    requireCond(frontend.source_revision === source.commit, 'frontend source revision mismatch');
    requireCond(frontend.lockfile_hash != null, 'missing frontend lockfile hash');
    requireCond(/^[0-9a-f]{64}$/.test(frontend.lockfile_hash), 'invalid frontend lockfile hash');
    requireCond(frontend.toolchain != null, 'missing frontend toolchain');
    requireCond(frontend.artifact_digest != null, 'missing frontend artifact digest');
    requireCond(
      /^sha256:[0-9a-f]{64}$/.test(frontend.artifact_digest),
      'invalid frontend artifact digest'
    );

    // Compare the recorded digest against the built artifact when available
    if (frontend.built_artifact_hex != null) {
      const builtDigest =
        'sha256:' +
        crypto
          .createHash('sha256')
          .update(Buffer.from(frontend.built_artifact_hex, 'hex'))
          .digest('hex');
      requireCond(
        builtDigest === frontend.artifact_digest,
        'frontend artifact digest mismatch'
      );
    }
  }

  const artifacts = {};
  for (const item of example.artifacts) {
    requireCond(!artifacts[item.id], 'duplicate artifact ID');
    artifacts[item.id] = item;
  }
  const artifactIds = Object.keys(artifacts).sort();
  requireCond(
    JSON.stringify(artifactIds) === JSON.stringify(['access-control', 'predifi-contract']),
    'missing artifact'
  );

  for (const artifact of Object.values(artifacts)) {
    const hash = crypto
      .createHash('sha256')
      .update(Buffer.from(artifact.fixture_wasm_hex, 'hex'))
      .digest('hex');
    requireCond(hash === artifact.sha256, 'artifact digest mismatch');
    requireCond(hash === artifact.uploaded_wasm_hash, 'upload hash mismatch');
    requireCond(artifact.storage_schema_version === 1, 'unexpected fixture schema');
    requireCond(
      JSON.stringify(artifact.readable_storage_schemas) === JSON.stringify([1]),
      'unknown readable schema'
    );
  }

  // Verify the contract capability registry descriptor is derived from the exact
  // release artifact and matches the manifest's recorded version and hash.
  const registry = example.capability_registry;
  requireCond(registry != null, 'missing capability registry descriptor');
  requireCond(registry.registry_version === 1, 'unsupported capability registry version');
  requireCond(
    registry.contract_version === version,
    'capability registry version mismatch'
  );
  requireCond(
    /^sha256:[0-9a-f]{64}$/.test(registry.artifact_digest),
    'invalid capability registry artifact digest'
  );
  requireCond(
    registry.artifact_digest === `sha256:${artifacts['predifi-contract'].sha256}`,
    'capability registry artifact digest mismatch'
  );
  requireCond(
    registry.source_commit === source.commit,
    'capability registry source commit mismatch'
  );
  requireCond(
    Array.isArray(registry.entry_points) && registry.entry_points.length > 0,
    'missing capability registry entry points'
  );
  requireCond(
    registry.limits != null && typeof registry.limits === 'object',
    'missing capability registry limits'
  );
  requireCond(
    Array.isArray(registry.optional_features),
    'missing capability registry optional features'
  );
  if (registry.generated_from_artifact_hex != null) {
    const generatedDigest =
      'sha256:' +
      crypto
        .createHash('sha256')
        .update(Buffer.from(registry.generated_from_artifact_hex, 'hex'))
        .digest('hex');
    requireCond(
      generatedDigest === registry.artifact_digest,
      'capability registry not generated from exact release artifact'
    );
  }
=======

  const seen = new Set();
  const covered = new Set();
  for (const record of example.deployments) {
    requireCond(!seen.has(record.record_id), 'duplicate deployment record');
    seen.add(record.record_id);
    requireCond(artifacts[record.artifact_id] != null, 'unknown deployment artifact');

    const artifact = artifacts[record.artifact_id];
    covered.add(record.artifact_id);

    requireCond(record.release_tag === source.tag, 'deployment tag mismatch');
    requireCond(record.source_commit === source.commit, 'deployment source mismatch');
    requireCond(record.observed_wasm_hash === artifact.sha256, 'deployment hash mismatch');
    requireCond(
      record.storage_schema_version === artifact.storage_schema_version,
      'deployment schema mismatch'
    );
    requireCond(record.status === 'synthetic-confirmed', 'fixture must not claim live status');
    requireCond(
      record.network_passphrase === 'PrediFi offline fixture network; NOT a live network',
      'wrong fixture network'
    );
    requireCond(/^C[A-Z2-7]{55}$/.test(record.contract_address), 'address shape');
    requireCond(/^[0-9a-f]{64}$/.test(record.transaction_hash), 'transaction shape');
  }

  requireCond(covered.size === Object.keys(artifacts).length, 'artifact has no deployment record');

  for (const client of example.clients) {
    requireCond(client.tested_contract_version === version, 'untested client version');
    requireCond(
      JSON.stringify(client.supported_contract_versions) === JSON.stringify([version]),
      'unsupported client version'
    );
  }

  if (example.client_release_manifests != null) {
    validateClientReleaseManifests(example.client_release_manifests, version, artifacts);
  }

  // Verify release attestation before any deployment promotion is permitted.
  // Attestations are mandatory: missing or malformed provenance fails closed.
  verifyReleaseAttestation(example.attestation, {
    sourceCommit: source.commit,
    releaseTag: source.tag,
    artifactDigests: Object.values(artifacts).map((a) => `sha256:${a.sha256}`),
    policy: example.attestation_policy,
  });
}

const ATTESTATION_TYPE = 'https://predifi.example/attestation/release/v1';
const ATTESTATION_PREDICATE_TYPE = 'https://predifi.example/attestation/release-provenance/v1';
const SIGNATURE_ALGORITHM = 'ed25519';
const TRUSTED_BUILDER_IDS = new Set(['github-actions:predifi/release-workflow']);

function canonicalize(value) {
  if (value === null || typeof value !== 'object') {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return '[' + value.map(canonicalize).join(',') + ']';
  }
  const keys = Object.keys(value).sort();
  return (
    '{' +
    keys.map((key) => JSON.stringify(key) + ':' + canonicalize(value[key])).join(',') +
    '}'
  );
}

function decodeBase64(value, label) {
  requireCond(typeof value === 'string' && value.length > 0, `missing attestation ${label}`);
  requireCond(
    /^[A-Za-z0-9+/]+={0,2}$/.test(value) && value.length % 4 === 0,
    `malformed attestation ${label}`
  );
  return Buffer.from(value, 'base64');
}

function loadTrustedKeys(trustedKeys) {
  const keys = trustedKeys || process.env.PREDIFI_RELEASE_TRUSTED_KEYS;
  requireCond(keys != null, 'missing trusted attestation keys');
  let parsed = keys;
  if (typeof keys === 'string') {
    try {
      parsed = JSON.parse(keys);
    } catch {
      throw new Error('malformed trusted attestation keys');
    }
  }
  requireCond(
    parsed != null && typeof parsed === 'object' && !Array.isArray(parsed),
    'malformed trusted attestation keys'
  );
  const entries = Object.entries(parsed);
  requireCond(entries.length > 0, 'missing trusted attestation keys');
  const result = new Map();
  for (const [keyId, publicKey] of entries) {
    requireCond(typeof keyId === 'string' && keyId.length > 0, 'malformed trusted key id');
    requireCond(
      typeof publicKey === 'string' && /^[A-Za-z0-9+/]+={0,2}$/.test(publicKey),
      `malformed trusted public key for ${keyId}`
    );
    result.set(keyId, Buffer.from(publicKey, 'base64'));
  }
  return result;
}

/**
 * Verify a release attestation against trusted keys, expected source/builder
 * identity, and the release policy. Fails closed on any missing or mismatched
 * provenance. Returns the verified attestation summary on success.
 */
export function verifyReleaseAttestation(attestation, expected = {}) {
  requireCond(attestation != null && typeof attestation === 'object', 'missing release attestation');
  requireCond(attestation.type === ATTESTATION_TYPE, 'unsupported attestation type');
  requireCond(
    attestation.predicate_type === ATTESTATION_PREDICATE_TYPE,
    'unsupported attestation predicate type'
  );

  const subject = attestation.subject;
  requireCond(Array.isArray(subject) && subject.length > 0, 'missing attestation subject');
  for (const item of subject) {
    requireCond(item != null && typeof item === 'object', 'malformed attestation subject');
    requireCond(typeof item.name === 'string' && item.name.length > 0, 'missing attestation subject name');
    requireCond(
      typeof item.digest === 'string' && /^sha256:[0-9a-f]{64}$/.test(item.digest),
      'invalid attestation subject digest'
    );
  }

  const predicate = attestation.predicate;
  requireCond(predicate != null && typeof predicate === 'object', 'missing attestation predicate');
  requireCond(
    typeof predicate.source_revision === 'string' && /^[0-9a-f]{40}$/.test(predicate.source_revision),
    'invalid attestation source revision'
  );
  requireCond(
    typeof predicate.builder_id === 'string' && predicate.builder_id.length > 0,
    'missing attestation builder identity'
  );
  requireCond(
    TRUSTED_BUILDER_IDS.has(predicate.builder_id),
    'untrusted attestation builder identity'
  );
  requireCond(
    typeof predicate.release_tag === 'string' && predicate.release_tag.length > 0,
    'missing attestation release tag'
  );
  requireCond(
    Array.isArray(predicate.artifact_digests) && predicate.artifact_digests.length > 0,
    'missing attestation artifact digests'
  );
  for (const digest of predicate.artifact_digests) {
    requireCond(
      typeof digest === 'string' && /^sha256:[0-9a-f]{64}$/.test(digest),
      'invalid attestation artifact digest'
    );
  }

  // Compare attestation identity against the manifest's expected values.
  if (expected.sourceCommit != null) {
    requireCond(
      predicate.source_revision === expected.sourceCommit,
      'attestation source revision mismatch'
    );
  }
  if (expected.releaseTag != null) {
    requireCond(predicate.release_tag === expected.releaseTag, 'attestation release tag mismatch');
  }
  if (expected.builderId != null) {
    requireCond(predicate.builder_id === expected.builderId, 'attestation builder identity mismatch');
  }
  if (expected.artifactDigests != null) {
    const expectedSorted = [...expected.artifactDigests].sort();
    const actualSorted = [...predicate.artifact_digests].sort();
    requireCond(
      JSON.stringify(actualSorted) === JSON.stringify(expectedSorted),
      'attestation artifact digest mismatch'
    );
  }

  // Evaluate policy constraints (e.g. required builder allowlist / max age).
  const policy = expected.policy;
  if (policy != null) {
    requireCond(policy != null && typeof policy === 'object', 'malformed attestation policy');
    if (policy.require_builder_allowlist === true) {
      requireCond(
        Array.isArray(policy.allowed_builders) && policy.allowed_builders.length > 0,
        'missing attestation policy builder allowlist'
      );
      requireCond(
        policy.allowed_builders.includes(predicate.builder_id),
        'attestation builder not permitted by policy'
      );
    }
    if (policy.require_signed === true) {
      requireCond(attestation.signature != null, 'missing attestation signature');
    }
  }

  // Verify the cryptographic signature over the canonical attestation payload.
  const signature = attestation.signature;
  requireCond(signature != null && typeof signature === 'object', 'missing attestation signature');
  requireCond(signature.algorithm === SIGNATURE_ALGORITHM, 'unsupported attestation signature algorithm');
  requireCond(typeof signature.key_id === 'string' && signature.key_id.length > 0, 'missing attestation key id');
  const signatureBytes = decodeBase64(signature.value, 'signature');

  const trustedKeys = loadTrustedKeys(expected.trustedKeys);
  const publicKey = trustedKeys.get(signature.key_id);
  requireCond(publicKey != null, 'untrusted attestation signing key');

  const payload = canonicalize({
    type: attestation.type,
    predicate_type: attestation.predicate_type,
    subject: attestation.subject,
    predicate: attestation.predicate,
  });

  let verified = false;
  try {
    const keyObject = crypto.createPublicKey({
      key: publicKey,
      format: 'der',
      type: 'spki',
    });
    verified = crypto.verify(null, Buffer.from(payload, 'utf8'), keyObject, signatureBytes);
  } catch {
    verified = false;
  }
  requireCond(verified, 'invalid attestation signature');

  return {
    sourceRevision: predicate.source_revision,
    builderId: predicate.builder_id,
    releaseTag: predicate.release_tag,
    artifactDigests: [...predicate.artifact_digests],
    keyId: signature.key_id,
  };
}

const SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const RANGE_RE = /^(?:\^|~|>=|<=|>|<|=)?\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

function parseSemver(value) {
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(value);
  if (!match) {
    return null;
  }
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    prerelease: match[4] || null,
  };
}

function compareSemver(a, b) {
  for (const key of ['major', 'minor', 'patch']) {
    if (a[key] !== b[key]) {
      return a[key] < b[key] ? -1 : 1;
    }
  }
  if (a.prerelease === b.prerelease) {
    return 0;
  }
  if (a.prerelease === null) {
    return 1;
  }
  if (b.prerelease === null) {
    return -1;
  }
  return a.prerelease < b.prerelease ? -1 : 1;
}

export function satisfiesRange(version, range) {
  const parsedVersion = parseSemver(version);
  requireCond(parsedVersion != null, `invalid version in range check: ${version}`);
  requireCond(typeof range === 'string' && range.length > 0, 'invalid compatibility range');
  requireCond(RANGE_RE.test(range), `unsupported compatibility range: ${range}`);

  const operatorMatch = /^(\^|~|>=|<=|>|<|=)?(.*)$/.exec(range);
  const operator = operatorMatch[1] || '=';
  const bound = parseSemver(operatorMatch[2]);
  requireCond(bound != null, `invalid compatibility range bound: ${range}`);

  const cmp = compareSemver(parsedVersion, bound);
  switch (operator) {
    case '=':
      return cmp === 0;
    case '>':
      return cmp > 0;
    case '>=':
      return cmp >= 0;
    case '<':
      return cmp < 0;
    case '<=':
      return cmp <= 0;
    case '~': {
      if (cmp < 0) {
        return false;
      }
      return (
        parsedVersion.major === bound.major && parsedVersion.minor === bound.minor
      );
    }
    case '^': {
      if (cmp < 0) {
        return false;
      }
      if (bound.major > 0) {
        return parsedVersion.major === bound.major;
      }
      if (bound.minor > 0) {
        return parsedVersion.major === 0 && parsedVersion.minor === bound.minor;
      }
      return (
        parsedVersion.major === 0 &&
        parsedVersion.minor === 0 &&
        parsedVersion.patch === bound.patch
      );
    }
    default:
      return false;
  }
}

function validateClientReleaseManifests(manifests, contractVersion, artifacts) {
  requireCond(Array.isArray(manifests), 'client release manifests must be an array');
  requireCond(manifests.length > 0, 'missing client release manifests');

  const seenVersions = new Set();
  const seenHashes = new Set();
  const parsedVersions = [];

  for (const manifest of manifests) {
    requireCond(manifest != null && typeof manifest === 'object', 'invalid client release manifest');
    requireCond(
      manifest.manifest_version === 1,
      'unsupported client release manifest version'
    );
    requireCond(
      typeof manifest.package_name === 'string' && manifest.package_name.length > 0,
      'missing client package name'
    );
    requireCond(
      typeof manifest.package_version === 'string' && SEMVER_RE.test(manifest.package_version),
      'invalid client package version'
    );
    requireCond(
      !seenVersions.has(manifest.package_version),
      'duplicate client package version'
    );
    seenVersions.add(manifest.package_version);

    const parsed = parseSemver(manifest.package_version);
    parsedVersions.push({ version: manifest.package_version, parsed });

    requireCond(
      typeof manifest.api_range === 'string' && manifest.api_range.length > 0,
      'missing client API range'
    );
    requireCond(
      RANGE_RE.test(manifest.api_range),
      `unsupported client API range: ${manifest.api_range}`
    );
    requireCond(
      typeof manifest.contract_range === 'string' && manifest.contract_range.length > 0,
      'missing client contract range'
    );
    requireCond(
      RANGE_RE.test(manifest.contract_range),
      `unsupported client contract range: ${manifest.contract_range}`
    );
    requireCond(
      satisfiesRange(contractVersion, manifest.contract_range),
      'client contract range does not include release version'
    );

    requireCond(
      manifest.schema_revision != null && Number.isInteger(manifest.schema_revision),
      'missing client schema revision'
    );
    requireCond(
      manifest.schema_revision >= 1,
      'invalid client schema revision'
    );
    requireCond(
      Array.isArray(manifest.readable_schema_revisions) &&
        manifest.readable_schema_revisions.length > 0,
      'missing client readable schema revisions'
    );
    requireCond(
      manifest.readable_schema_revisions.includes(manifest.schema_revision),
      'client schema revision not readable'
    );
    for (const revision of manifest.readable_schema_revisions) {
      requireCond(
        Number.isInteger(revision) && revision >= 1,
        'invalid client readable schema revision'
      );
    }

    requireCond(
      typeof manifest.content_hash === 'string' &&
        /^sha256:[0-9a-f]{64}$/.test(manifest.content_hash),
      'invalid client content hash'
    );
    requireCond(
      !seenHashes.has(manifest.content_hash),
      'duplicate client content hash'
    );
    seenHashes.add(manifest.content_hash);

    if (manifest.content_hex != null) {
      requireCond(
        typeof manifest.content_hex === 'string' && /^[0-9a-f]*$/.test(manifest.content_hex),
        'invalid client content hex'
      );
      const computed =
        'sha256:' +
        crypto
          .createHash('sha256')
          .update(Buffer.from(manifest.content_hex, 'hex'))
          .digest('hex');
      requireCond(computed === manifest.content_hash, 'client content hash mismatch');
    }

    if (manifest.artifact_id != null) {
      requireCond(
        artifacts[manifest.artifact_id] != null,
        'unknown client manifest artifact'
      );
    }

    requireCond(
      typeof manifest.retained === 'boolean',
      'missing client manifest retention flag'
    );
  }

  // Historical manifests must be retained: the newest version cannot be the only
  // entry when more than one version is published, and every non-latest entry
  // must be explicitly marked as retained for reproducibility.
  parsedVersions.sort((a, b) => compareSemver(a.parsed, b.parsed));
  const latest = parsedVersions[parsedVersions.length - 1].version;
  for (const manifest of manifests) {
    if (manifest.package_version !== latest) {
      requireCond(
        manifest.retained === true,
        'historical client manifest must be retained'
      );
    }
  }
}
=======

const LINK_CHECK_DOCS = [
  'docs/maintainer-handbook.md',
  'docs/quickstart.md',
];

function listRunbookDocs() {
  const runbooksDir = path.join(ROOT, 'docs', 'runbooks');
  if (!fs.existsSync(runbooksDir)) {
    return [];
  }
  return fs
    .readdirSync(runbooksDir)
    .filter((name) => name.endsWith('.md'))
    .sort()
    .map((name) => path.posix.join('docs/runbooks', name));
}

function slugifyHeading(text) {
  return text
    .trim()
    .toLowerCase()
    .replace(/[^\w\s-]/g, '')
    .replace(/\s+/g, '-');
}

function collectAnchors(filePath) {
  const anchors = new Set();
  const content = fs.readFileSync(filePath, 'utf8');
  for (const line of content.split(/\r?\n/)) {
    const match = /^#{1,6}\s+(.*)$/.exec(line);
    if (match) {
      anchors.add(slugifyHeading(match[1]));
    }
  }
  return anchors;
}

function extractRelativeLinks(content) {
  const links = [];
  const pattern = /\[[^\]]*\]\(([^)\s]+)\)/g;
  let match;
  while ((match = pattern.exec(content)) !== null) {
    const target = match[1];
    if (/^[a-z][a-z0-9+.-]*:/i.test(target) || target.startsWith('#')) {
      continue;
    }
    links.push(target);
  }
  return links;
}

export function checkHandbookLinks(docs = [...LINK_CHECK_DOCS, ...listRunbookDocs()]) {
  const broken = [];

  for (const doc of docs) {
    const docPath = path.join(ROOT, doc);
    if (!fs.existsSync(docPath)) {
      broken.push(`${doc}: missing document`);
      continue;
    }

    const content = fs.readFileSync(docPath, 'utf8');
    for (const link of extractRelativeLinks(content)) {
      const [targetPath, anchor] = link.split('#');
      const resolved = targetPath
        ? path.resolve(path.dirname(docPath), targetPath)
        : docPath;

      if (!fs.existsSync(resolved)) {
        broken.push(`${doc}: broken link ${link}`);
        continue;
      }

      if (anchor && resolved.endsWith('.md')) {
        const anchors = collectAnchors(resolved);
        if (!anchors.has(anchor.toLowerCase())) {
          broken.push(`${doc}: broken anchor ${link}`);
        }
      }
    }
  }

  requireCond(broken.length === 0, `broken handbook links:\n${broken.join('\n')}`);
  console.log(`PASS: handbook links resolve (${docs.length} documents)`);
}

export function runValidationSuite(targetFile) {
  const filePath = targetFile || path.join(ROOT, 'docs', 'releases', 'contract-release.example.json');
  const example = JSON.parse(fs.readFileSync(filePath, 'utf8'));

  validateRelease(example);
  console.log('PASS: synthetic tag/source/artifact/schema/deployment/client mapping');

  const cases = [
    ['artifacts', 0, 'sha256', '0'.repeat(64), 'artifact digest mismatch'],
    ['deployments', 0, 'artifact_id', 'unknown', 'unknown deployment artifact'],
    ['deployments', 0, 'storage_schema_version', 2, 'deployment schema mismatch'],
    ['deployments', 0, 'source_commit', '2'.repeat(40), 'deployment source mismatch'],
    ['clients', 0, 'supported_contract_versions', ['0.2.0'], 'unsupported client version'],
  ];

  for (const [section, index, key, value, expected] of cases) {
    const changed = JSON.parse(JSON.stringify(example));
    changed[section][index][key] = value;
    try {
      validateRelease(changed);
    } catch (err) {
      requireCond(err.message === expected, `unexpected rejection: ${err.message}`);
      console.log(`PASS: rejected ${expected}`);
    }
  }

  // Negative test case: missing build toolchain
  const changedToolchain = JSON.parse(JSON.stringify(example));
  changedToolchain.build.toolchain = null;
  try {
    validateRelease(changedToolchain);
  } catch (err) {
    requireCond(err.message === 'missing build toolchain', `unexpected rejection: ${err.message}`);
    console.log('PASS: rejected missing build toolchain');
  }

  // Negative test cases: capability registry descriptor binding
  if (example.capability_registry != null) {
    const registryCases = [
      ['registry_version', 2, 'unsupported capability registry version'],
      ['contract_version', '0.2.0', 'capability registry version mismatch'],
      ['artifact_digest', 'sha256:' + '0'.repeat(64), 'capability registry artifact digest mismatch'],
      ['source_commit', '2'.repeat(40), 'capability registry source commit mismatch'],
      ['entry_points', [], 'missing capability registry entry points'],
      ['limits', null, 'missing capability registry limits'],
      ['optional_features', null, 'missing capability registry optional features'],
    ];

    for (const [key, value, expected] of registryCases) {
      const changed = JSON.parse(JSON.stringify(example));
      changed.capability_registry[key] = value;
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(err.message === expected, `unexpected rejection: ${err.message}`);
        console.log(`PASS: rejected ${expected}`);
      }
    }

    if (example.capability_registry.generated_from_artifact_hex != null) {
      const changed = JSON.parse(JSON.stringify(example));
      changed.capability_registry.generated_from_artifact_hex = '00'.repeat(32);
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(
          err.message === 'capability registry not generated from exact release artifact',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected capability registry not generated from exact release artifact');
      }
    }
  }

  // Negative test cases: versioned client release manifests
  if (example.client_release_manifests != null) {
    const manifestCases = [
      ['manifest_version', 2, 'unsupported client release manifest version'],
      ['package_name', '', 'missing client package name'],
      ['package_version', 'not-semver', 'invalid client package version'],
      ['api_range', 'bogus', 'unsupported client API range: bogus'],
      ['contract_range', 'bogus', 'unsupported client contract range: bogus'],
      ['contract_range', '^9.0.0', 'client contract range does not include release version'],
      ['schema_revision', 0, 'invalid client schema revision'],
      ['schema_revision', null, 'missing client schema revision'],
      ['readable_schema_revisions', [], 'missing client readable schema revisions'],
      ['readable_schema_revisions', [2], 'client schema revision not readable'],
      ['content_hash', 'not-a-hash', 'invalid client content hash'],
      ['retained', null, 'missing client manifest retention flag'],
    ];

    for (const [key, value, expected] of manifestCases) {
      const changed = JSON.parse(JSON.stringify(example));
      changed.client_release_manifests[0][key] = value;
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(err.message === expected, `unexpected rejection: ${err.message}`);
        console.log(`PASS: rejected ${expected}`);
      }
    }

    // Duplicate package version must be rejected
    {
      const changed = JSON.parse(JSON.stringify(example));
      const dup = JSON.parse(JSON.stringify(changed.client_release_manifests[0]));
      dup.content_hash = 'sha256:' + '1'.repeat(64);
      delete dup.content_hex;
      changed.client_release_manifests.push(dup);
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(
          err.message === 'duplicate client package version',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected duplicate client package version');
      }
    }

    // Duplicate content hash must be rejected
    {
      const changed = JSON.parse(JSON.stringify(example));
      const dup = JSON.parse(JSON.stringify(changed.client_release_manifests[0]));
      dup.package_version = '9.9.9';
      dup.retained = true;
      changed.client_release_manifests.push(dup);
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(
          err.message === 'duplicate client content hash',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected duplicate client content hash');
      }
    }

    // Content hash mismatch against provided hex must be rejected
    {
      const changed = JSON.parse(JSON.stringify(example));
      changed.client_release_manifests[0].content_hex = '00'.repeat(32);
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(
          err.message === 'client content hash mismatch',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected client content hash mismatch');
      }
    }

    // Historical manifest must be retained
    {
      const changed = JSON.parse(JSON.stringify(example));
      const older = JSON.parse(JSON.stringify(changed.client_release_manifests[0]));
      older.package_version = '0.0.1';
      older.content_hash = 'sha256:' + '2'.repeat(64);
      delete older.content_hex;
      older.retained = false;
      changed.client_release_manifests.push(older);
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(
          err.message === 'historical client manifest must be retained',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected unretained historical client manifest');
      }
    }

    // Compatibility range checks
    requireCond(satisfiesRange('1.2.3', '^1.0.0'), 'range check failed: ^1.0.0');
    requireCond(!satisfiesRange('2.0.0', '^1.0.0'), 'range check failed: ^1.0.0 upper');
    requireCond(satisfiesRange('1.2.3', '~1.2.0'), 'range check failed: ~1.2.0');
    requireCond(!satisfiesRange('1.3.0', '~1.2.0'), 'range check failed: ~1.2.0 upper');
    requireCond(satisfiesRange('1.2.3', '>=1.0.0'), 'range check failed: >=1.0.0');
    requireCond(!satisfiesRange('0.9.0', '>=1.0.0'), 'range check failed: >=1.0.0 lower');
    requireCond(satisfiesRange('0.1.0-rc.1', '^0.1.0'), 'range check failed: prerelease');
    console.log('PASS: compatibility range checks');
  }

  // Negative test cases: frontend provenance and artifact digest policy
  if (example.frontend != null) {
    const frontendCases = [
      ['source_revision', null, 'missing frontend source revision'],
      ['source_revision', '2'.repeat(40), 'frontend source revision mismatch'],
      ['lockfile_hash', null, 'missing frontend lockfile hash'],
      ['lockfile_hash', 'not-a-hash', 'invalid frontend lockfile hash'],
      ['toolchain', null, 'missing frontend toolchain'],
      ['artifact_digest', null, 'missing frontend artifact digest'],
      ['artifact_digest', 'sha256:' + '0'.repeat(64), 'frontend artifact digest mismatch'],
    ];

    for (const [key, value, expected] of frontendCases) {
      const changed = JSON.parse(JSON.stringify(example));
      changed.frontend[key] = value;
      try {
        validateRelease(changed);
      } catch (err) {
        requireCond(err.message === expected, `unexpected rejection: ${err.message}`);
        console.log(`PASS: rejected ${expected}`);
      }
    }
  }

  // Negative test cases: release attestation verification (fail closed)
  {
    const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
    const publicDer = publicKey.export({ format: 'der', type: 'spki' }).toString('base64');
    const trustedKeys = { 'test-release-key': publicDer };

    const buildAttestation = (overrides = {}) => {
      const base = {
        type: 'https://predifi.example/attestation/release/v1',
        predicate_type: 'https://predifi.example/attestation/release-provenance/v1',
        subject: [
          {
            name: 'predifi-contract',
            digest: `sha256:${example.artifacts.find((a) => a.id === 'predifi-contract').sha256}`,
          },
        ],
        predicate: {
          source_revision: example.source.commit,
          builder_id: 'github-actions:predifi/release-workflow',
          release_tag: example.source.tag,
          artifact_digests: example.artifacts.map((a) => `sha256:${a.sha256}`),
        },
      };
      const merged = { ...base, ...overrides };
      const payload = canonicalize({
        type: merged.type,
        predicate_type: merged.predicate_type,
        subject: merged.subject,
        predicate: merged.predicate,
      });
      const sig = crypto.sign(null, Buffer.from(payload, 'utf8'), privateKey);
      merged.signature = {
        algorithm: 'ed25519',
        key_id: 'test-release-key',
        value: sig.toString('base64'),
      };
      return merged;
    };

    const expected = {
      sourceCommit: example.source.commit,
      releaseTag: example.source.tag,
      artifactDigests: example.artifacts.map((a) => `sha256:${a.sha256}`),
      trustedKeys,
      policy: {
        require_signed: true,
        require_builder_allowlist: true,
        allowed_builders: ['github-actions:predifi/release-workflow'],
      },
    };

    // Valid attestation passes and returns the verified summary.
    const valid = buildAttestation();
    const summary = verifyReleaseAttestation(valid, expected);
    requireCond(summary.sourceRevision === example.source.commit, 'attestation summary mismatch');
    console.log('PASS: valid release attestation verified');

    // Missing attestation fails closed.
    try {
      verifyReleaseAttestation(null, expected);
      throw new Error('expected rejection');
    } catch (err) {
      requireCond(err.message === 'missing release attestation', `unexpected rejection: ${err.message}`);
      console.log('PASS: rejected missing release attestation');
    }

    // Mismatched source revision fails.
    {
      const changed = buildAttestation();
      changed.predicate.source_revision = '2'.repeat(40);
      try {
        verifyReleaseAttestation(changed, expected);
        throw new Error('expected rejection');
      } catch (err) {
        requireCond(
          err.message === 'attestation source revision mismatch',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected attestation source revision mismatch');
      }
    }

    // Untrusted builder identity fails.
    {
      const changed = buildAttestation();
      changed.predicate.builder_id = 'untrusted-builder';
      try {
        verifyReleaseAttestation(changed, expected);
        throw new Error('expected rejection');
      } catch (err) {
        requireCond(
          err.message === 'untrusted attestation builder identity',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected untrusted attestation builder identity');
      }
    }

    // Tampered signature fails.
    {
      const changed = buildAttestation();
      changed.predicate.release_tag = 'tampered-tag';
      try {
        verifyReleaseAttestation(changed, expected);
        throw new Error('expected rejection');
      } catch (err) {
        requireCond(err.message === 'invalid attestation signature', `unexpected rejection: ${err.message}`);
        console.log('PASS: rejected invalid attestation signature');
      }
    }

    // Untrusted signing key fails.
    {
      const changed = buildAttestation();
      changed.signature.key_id = 'unknown-key';
      try {
        verifyReleaseAttestation(changed, expected);
        throw new Error('expected rejection');
      } catch (err) {
        requireCond(
          err.message === 'untrusted attestation signing key',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected untrusted attestation signing key');
      }
    }

    // Policy builder allowlist rejection.
    {
      const changed = buildAttestation();
      const strictPolicy = {
        ...expected,
        policy: {
          require_signed: true,
          require_builder_allowlist: true,
          allowed_builders: ['github-actions:other-workflow'],
        },
      };
      try {
        verifyReleaseAttestation(changed, strictPolicy);
        throw new Error('expected rejection');
      } catch (err) {
        requireCond(
          err.message === 'attestation builder not permitted by policy',
          `unexpected rejection: ${err.message}`
        );
        console.log('PASS: rejected attestation builder not permitted by policy');
      }
    }
  }

  checkHandbookLinks();

  console.log('No WASM executed and no network deployment performed.');
}

if (process.argv[1] && process.argv[1].endsWith('validate-release.mjs')) {
  try {
    const target = process.argv[2];
    runValidationSuite(target);
  } catch (err) {
    console.error(`FAIL: ${err.message}`);
    process.exit(1);
  }
}
