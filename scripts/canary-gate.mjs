#!/usr/bin/env node
/**
 * Canary gate evaluator for backend/frontend releases (#112).
 * Fail closed: bad/missing metrics → halt (unless explicit manual override).
 *
 * Usage:
 *   node scripts/canary-gate.mjs --target backend --metrics path/to/metrics.json
 *   node scripts/canary-gate.mjs --target frontend --metrics metrics.json --override "reason"
 *
 * Metrics JSON shape:
 * {
 *   "healthSuccessRate": 0.995,
 *   "errorRate": 0.004,
 *   "p95LatencyMs": 800,
 *   "observedSeconds": 300
 * }
 */

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.join(__dirname, '..');

export function loadPolicy(policyPath = path.join(ROOT, 'deploy/canary/policy.json')) {
  return JSON.parse(fs.readFileSync(policyPath, 'utf8'));
}

/**
 * Verify release attestation before promotion (#490).
 * Fail closed: missing/mismatched provenance → halt.
 *
 * Attestation shape:
 * {
 *   "artifactDigest": "sha256:...",
 *   "sourceRevision": "<git sha>",
 *   "builderIdentity": "https://github.com/.../.github/workflows/release.yml@refs/tags/v1.2.3",
 *   "signature": { "verified": true, "signer": "..." },
 *   "policy": { "id": "release-policy", "version": "1" }
 * }
 */
export function verifyAttestation({ attestation, expected }) {
  const reasons = [];
  if (attestation == null || typeof attestation !== 'object') {
    reasons.push('missing release attestation — fail closed');
    return { ok: false, reasons };
  }
  if (attestation.signature?.verified !== true) {
    reasons.push('artifact signature not verified');
  }
  if (!expected?.artifactDigest || attestation.artifactDigest !== expected.artifactDigest) {
    reasons.push(
      `artifact digest mismatch: expected ${expected?.artifactDigest ?? '<none>'}, got ${attestation.artifactDigest ?? '<none>'}`,
    );
  }
  if (!expected?.sourceRevision || attestation.sourceRevision !== expected.sourceRevision) {
    reasons.push(
      `source revision mismatch: expected ${expected?.sourceRevision ?? '<none>'}, got ${attestation.sourceRevision ?? '<none>'}`,
    );
  }
  if (!expected?.builderIdentity || attestation.builderIdentity !== expected.builderIdentity) {
    reasons.push(
      `builder identity mismatch: expected ${expected?.builderIdentity ?? '<none>'}, got ${attestation.builderIdentity ?? '<none>'}`,
    );
  }
  if (
    !expected?.policyId ||
    attestation.policy?.id !== expected.policyId ||
    (expected.policyVersion != null && attestation.policy?.version !== expected.policyVersion)
  ) {
    reasons.push(
      `policy mismatch: expected ${expected?.policyId ?? '<none>'}@${expected?.policyVersion ?? '<any>'}, got ${attestation.policy?.id ?? '<none>'}@${attestation.policy?.version ?? '<none>'}`,
    );
  }
  return { ok: reasons.length === 0, reasons };
}

/**
 * Validate effective runtime container policy for the deployed image (#491).
 * Fail closed: missing inventory or violated constraints → halt.
 *
 * Runtime shape:
 * {
 *   "effectiveUser": "10001:10001",
 *   "capabilities": ["NET_BIND_SERVICE"],
 *   "writablePaths": ["/tmp"],
 *   "networkExposure": { "publicPorts": [443], "bindAddress": "0.0.0.0" },
 *   "baseImage": { "name": "node", "tag": "22-alpine", "digest": "sha256:..." }
 * }
 */
export function validateRuntimePolicy({ runtime, policy }) {
  const reasons = [];
  const rules = policy?.runtime;
  if (!rules) {
    reasons.push('missing runtime policy — fail closed');
    return { ok: false, reasons };
  }
  if (runtime == null || typeof runtime !== 'object') {
    reasons.push('missing runtime inventory — fail closed');
    return { ok: false, reasons };
  }

  const user = String(runtime.effectiveUser ?? '');
  if (!user || user === '0' || user.startsWith('0:') || user === 'root') {
    reasons.push(`effective user must be non-root, got ${user || '<none>'}`);
  }

  const allowedCaps = new Set(rules.allowedCapabilities ?? []);
  for (const cap of runtime.capabilities ?? []) {
    if (!allowedCaps.has(cap)) {
      reasons.push(`disallowed capability: ${cap}`);
    }
  }

  const allowedPaths = new Set(rules.allowedWritablePaths ?? []);
  for (const p of runtime.writablePaths ?? []) {
    if (!allowedPaths.has(p)) {
      reasons.push(`disallowed writable path: ${p}`);
    }
  }

  const allowedPorts = new Set(rules.allowedPublicPorts ?? []);
  for (const port of runtime.networkExposure?.publicPorts ?? []) {
    if (!allowedPorts.has(port)) {
      reasons.push(`disallowed public port: ${port}`);
    }
  }
  if (
    rules.forbidWildcardBind &&
    runtime.networkExposure?.bindAddress === '0.0.0.0'
  ) {
    reasons.push('wildcard bind address 0.0.0.0 is forbidden');
  }

  const base = runtime.baseImage;
  if (!base?.name || !base?.tag || !base?.digest) {
    reasons.push('base image inventory incomplete (name, tag, digest required)');
  } else {
    const allowedBases = rules.allowedBaseImages ?? [];
    const match = allowedBases.some(
      (b) => b.name === base.name && b.tag === base.tag,
    );
    if (!match) {
      reasons.push(`base image not in allowlist: ${base.name}:${base.tag}`);
    }
  }

  return { ok: reasons.length === 0, reasons };
}

export function evaluateCanary({
  policy,
  target,
  metrics,
  overrideReason,
  attestation,
  expectedAttestation,
  runtime,
}) {
  const audit = {
    at: new Date().toISOString(),
    target,
    decision: null,
    reasons: [],
    override: null,
  };

  const cfg = policy?.targets?.[target];
  if (!cfg) {
    audit.decision = 'halt';
    audit.reasons.push(`unknown target: ${target}`);
    return audit;
  }

  // Provenance and runtime policy gates run before any promotion decision and
  // are never bypassable by manual override.
  const attestationResult = verifyAttestation({
    attestation,
    expected: expectedAttestation,
  });
  audit.attestation = { ok: attestationResult.ok, reasons: attestationResult.reasons };
  if (!attestationResult.ok) {
    audit.reasons.push(...attestationResult.reasons);
    audit.decision = 'halt';
    return audit;
  }

  const runtimeResult = validateRuntimePolicy({ runtime, policy });
  audit.runtime = { ok: runtimeResult.ok, reasons: runtimeResult.reasons };
  if (!runtimeResult.ok) {
    audit.reasons.push(...runtimeResult.reasons);
    audit.decision = 'halt';
    return audit;
  }

  if (metrics == null || typeof metrics !== 'object') {
    audit.decision = 'halt';
    audit.reasons.push('missing metrics — fail closed');
    return audit;
  }
=======

  const { success, observationWindowSeconds, autoStop, canaryPercent } = cfg;
  audit.canaryPercent = canaryPercent;
  audit.observationWindowSeconds = observationWindowSeconds;

  if (
    typeof metrics.observedSeconds === 'number' &&
    metrics.observedSeconds < observationWindowSeconds
  ) {
    audit.decision = 'halt';
    audit.reasons.push(
      `observation window incomplete: ${metrics.observedSeconds}s < ${observationWindowSeconds}s`,
    );
  }

  if (metrics.healthSuccessRate < success.minHealthSuccessRate) {
    audit.reasons.push(
      `healthSuccessRate ${metrics.healthSuccessRate} < ${success.minHealthSuccessRate}`,
    );
  }
  if (metrics.errorRate > success.maxErrorRate) {
    audit.reasons.push(
      `errorRate ${metrics.errorRate} > ${success.maxErrorRate}`,
    );
  }
  if (metrics.p95LatencyMs > success.maxP95LatencyMs) {
    audit.reasons.push(
      `p95LatencyMs ${metrics.p95LatencyMs} > ${success.maxP95LatencyMs}`,
    );
  }

  const failed = audit.reasons.length > 0;

  if (failed) {
    if (
      policy.manualOverride?.allowed &&
      typeof overrideReason === 'string' &&
      overrideReason.trim().length > 0
    ) {
      audit.decision = 'progress_override';
      audit.override = {
        reason: overrideReason.trim(),
        autoStopBypassed: true,
      };
      audit.reasons.push('manual override accepted with audit trail');
      return audit;
    }
    audit.decision = autoStop === false ? 'progress_auto_stop_disabled' : 'halt';
    return audit;
  }

  audit.decision = 'progress';
  return audit;
}

function arg(name) {
  const i = process.argv.indexOf(`--${name}`);
  if (i >= 0 && process.argv[i + 1]) return process.argv[i + 1];
  return undefined;
}

function readJson(filePath) {
  if (!filePath) return undefined;
  return JSON.parse(fs.readFileSync(filePath, 'utf8'));
}

function main() {
  const target = arg('target');
  const metricsPath = arg('metrics');
  const overrideReason = arg('override');
  const attestationPath = arg('attestation');
  const expectedPath = arg('expected');
  const runtimePath = arg('runtime');
  if (!target || !metricsPath) {
    console.error(
      'Usage: --target backend|frontend --metrics <file> [--attestation <file>] [--expected <file>] [--runtime <file>] [--override reason]',
    );
    process.exit(2);
  }
  const policy = loadPolicy();
  const metrics = readJson(metricsPath);
  const attestation = readJson(attestationPath);
  const expectedAttestation = readJson(expectedPath);
  const runtime = readJson(runtimePath);
  const audit = evaluateCanary({
    policy,
    target,
    metrics,
    overrideReason,
    attestation,
    expectedAttestation,
    runtime,
  });
  process.stdout.write(JSON.stringify(audit, null, 2) + '\n');
  if (audit.decision === 'halt') process.exit(1);
}

const isMain =
  process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isMain) main();
