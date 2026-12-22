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
const defaultContainerPolicyPath = path.resolve(__dirname, '..', 'ops', 'container-runtime-policy.production.json');
const policyPath = path.resolve(process.argv[2] || defaultPolicyPath);
const containerPolicyPath = path.resolve(process.argv[3] || defaultContainerPolicyPath);

const UNRESTRICTED_HOSTS = new Set(['0.0.0.0', '::', '*', '0.0.0.0/0', '::/0']);
const ALLOWED_PROTOCOLS = new Set(['tcp', 'udp']);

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
      if (!ALLOWED_PROTOCOLS.has(rule.protocol)) {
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

function validateContainerNetworkExposure(policy, containerPolicy) {
  const errors = [];
  const workloads = policy.workloads || {};
  const containers = (containerPolicy && containerPolicy.workloads) || {};
  if (Object.keys(containers).length === 0) {
    errors.push('container runtime policy must declare at least one workload');
    return errors;
  }
  for (const [workload, cfg] of Object.entries(workloads)) {
    const container = containers[workload];
    if (!container) {
      errors.push(`${workload}: missing container runtime policy entry for deployed workload`);
      continue;
    }
    const exposure = container.networkExposure;
    if (!exposure || typeof exposure !== 'object') {
      errors.push(`${workload}: container runtime policy must declare networkExposure`);
      continue;
    }
    if (exposure.publishAllPorts === true) {
      errors.push(`${workload}: publishAllPorts is prohibited in production`);
    }
    if (exposure.hostNetwork === true) {
      errors.push(`${workload}: hostNetwork is prohibited in production`);
    }
    const ports = exposure.ports;
    if (!Array.isArray(ports) || ports.length === 0) {
      errors.push(`${workload}: networkExposure.ports must declare at least one explicit port`);
      continue;
    }
    const seen = new Set();
    for (const entry of ports) {
      const label = `${workload}/port:${entry && entry.containerPort}`;
      if (!entry || typeof entry !== 'object') {
        errors.push(`${workload}: networkExposure.ports entries must be objects`);
        continue;
      }
      if (!Number.isInteger(entry.containerPort) || entry.containerPort < 1 || entry.containerPort > 65535) {
        errors.push(`${label}: explicit valid containerPort (1-65535) required`);
      }
      if (!ALLOWED_PROTOCOLS.has(entry.protocol)) {
        errors.push(`${label}: unsupported protocol "${entry.protocol}"`);
      }
      if (entry.hostPort !== undefined && (!Number.isInteger(entry.hostPort) || entry.hostPort < 1 || entry.hostPort > 65535)) {
        errors.push(`${label}: hostPort must be a valid port (1-65535) when set`);
      }
      if (UNRESTRICTED_HOSTS.has(entry.hostIp) || entry.hostIp === undefined || entry.hostIp === '') {
        errors.push(`${label}: hostIp must be an explicit non-wildcard bind address (found "${entry.hostIp}")`);
      }
      if (entry.exposedToPublic === true) {
        errors.push(`${label}: public exposure is prohibited unless explicitly approved`);
      }
      const key = `${entry.containerPort}/${entry.protocol}`;
      if (seen.has(key)) {
        errors.push(`${label}: duplicate port/protocol declaration`);
      }
      seen.add(key);
    }
    const expectedPorts = cfg.expectedPorts || [];
    for (const expected of expectedPorts) {
      const key = `${expected.port}/${expected.protocol}`;
      if (!seen.has(key)) {
        errors.push(`${workload}: expected port ${key} is not declared in container networkExposure`);
      }
    }
    for (const key of seen) {
      const [portStr, protocol] = key.split('/');
      const declared = expectedPorts.some((e) => e.port === Number(portStr) && e.protocol === protocol);
      if (!declared) {
        errors.push(`${workload}: container exposes undeclared port ${key} not present in expectedPorts`);
      }
    }
  }
  return errors;
}

function runValidation(policy, containerPolicy) {
  return [
    ...validatePolicy(policy),
    ...validateContainerNetworkExposure(policy, containerPolicy),
  ];
}

const raw = fs.readFileSync(policyPath, 'utf8');
const parsed = JSON.parse(raw);
const containerRaw = fs.readFileSync(containerPolicyPath, 'utf8');
const containerParsed = JSON.parse(containerRaw);
const errors = runValidation(parsed, containerParsed);
if (errors.length > 0) {
  console.error('[egress-policy] Validation failed:');
  for (const err of errors) console.error(`  - ${err}`);
  process.exit(1);
}
console.log(`[egress-policy] OK: ${Object.keys(parsed.workloads).length} production workloads validated with default-deny egress and container network exposure.`);

export { validatePolicy, validateContainerNetworkExposure, runValidation };
