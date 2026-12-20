#!/usr/bin/env node
/**
 * Validates production service workload egress policy manifests to ensure
 * default-deny posture, explicit ports/protocols, and zero wildcard 0.0.0.0/0 rules.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const defaultPolicyPath = path.resolve(__dirname, '..', 'ops', 'egress-allowlist.production.json');
const policyPath = path.resolve(process.argv[2] || defaultPolicyPath);

function validatePolicy(policy) {
  const errors = [];
  if (policy.defaultAction !== 'deny') {
    errors.push(`defaultAction must be "deny" (found "${policy.defaultAction}")`);
  }
  const workloads = policy.workloads || {};
  if (Object.keys(workloads).length === 0) {
    errors.push('At least one service workload must be declared in workloads');
  }
  for (const [workload, cfg] of Object.entries(workloads)) {
    for (const rule of cfg.allowedEgress || []) {
      if (!['tcp', 'udp'].includes(rule.protocol)) {
        errors.push(`${workload}/${rule.name}: wildcard or unsupported protocol "${rule.protocol}"`);
      }
      if (!Number.isInteger(rule.port) || rule.port < 1 || rule.port > 65535) {
        errors.push(`${workload}/${rule.name}: explicit valid port (1-65535) required`);
      }
      if (!Array.isArray(rule.destinations) || rule.destinations.length === 0) {
        errors.push(`${workload}/${rule.name}: destinations list cannot be empty`);
      }
      for (const dest of rule.destinations || []) {
        if (dest === '0.0.0.0/0' || dest === '::/0' || dest === '*') {
          errors.push(`${workload}/${rule.name}: unrestricted wildcard destination "${dest}" is prohibited in production`);
        }
      }
    }
  }
  return errors;
}

const raw = fs.readFileSync(policyPath, 'utf8');
const parsed = JSON.parse(raw);
const errors = validatePolicy(parsed);
if (errors.length > 0) {
  console.error('[egress-policy] Validation failed:');
  for (const err of errors) console.error(`  - ${err}`);
  process.exit(1);
}
console.log(`[egress-policy] OK: ${Object.keys(parsed.workloads).length} production workloads validated with default-deny egress.`);
