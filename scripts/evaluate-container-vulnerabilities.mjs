#!/usr/bin/env node
/**
 * Evaluates container image vulnerability scans against security policy.
 * Enforces blocking severities, fix SLA windows, and time-limited exception records.
 * Reports affected OS package paths and ensures unexempted findings fail the gate.
 *
 * Usage:
 *   node scripts/evaluate-container-vulnerabilities.mjs --policy deploy/security/vulnerability-policy.json --reports .scan-reports
 *   node scripts/evaluate-container-vulnerabilities.mjs --policy deploy/security/vulnerability-policy.json --report path/to/scan.json
 */

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.join(__dirname, '..');

export const DEFAULT_POLICY_PATH = path.join(ROOT, 'deploy/security/vulnerability-policy.json');
export const DEFAULT_RUNTIME_POLICY_PATH = path.join(ROOT, 'deploy/security/container-runtime-policy.json');

/**
 * Load and validate vulnerability policy configuration.
 */
export function loadPolicy(policyPath = DEFAULT_POLICY_PATH) {
  if (!fs.existsSync(policyPath)) {
    throw new Error(`Vulnerability policy not found at: ${policyPath}`);
  }
  const content = fs.readFileSync(policyPath, 'utf8');
  const policy = JSON.parse(content);

  if (!policy.severities?.blocking || !Array.isArray(policy.severities.blocking)) {
    throw new Error('Policy must define severities.blocking array');
  }
  if (!policy.fixSlaDays || typeof policy.fixSlaDays !== 'object') {
    throw new Error('Policy must define fixSlaDays mapping');
  }

  return policy;
}

/**
 * Normalizes scan findings from Trivy or standard JSON container scan reports.
 */
export function extractFindings(reportData, defaultArtifactName = 'unknown-image') {
  const artifactName = reportData.ArtifactName || defaultArtifactName;
  const findings = [];

  const results = Array.isArray(reportData.Results) ? reportData.Results : [];
  for (const res of results) {
    const target = res.Target || artifactName;
    const targetClass = res.Class || 'os-pkgs';
    const targetType = res.Type || '';

    const vulnerabilities = Array.isArray(res.Vulnerabilities) ? res.Vulnerabilities : [];
    for (const v of vulnerabilities) {
      const vulnId = v.VulnerabilityID || v.id || 'UNKNOWN-VULN';
      const pkgName = v.PkgName || v.package || 'unknown-pkg';
      const installedVersion = v.InstalledVersion || v.version || 'unknown-version';
      const fixedVersion = v.FixedVersion || v.fixed_version || null;
      const severity = (v.Severity || v.severity || 'UNKNOWN').toUpperCase();
      const publishedDate = v.PublishedDate || v.published_date || null;
      const title = v.Title || v.title || '';
      const primaryUrl = v.PrimaryURL || v.url || '';

      // Determine package path (e.g. /usr/lib/..., /lib/..., dpkg/apk package path)
      let packagePath = v.PkgPath || v.package_path || null;
      if (!packagePath) {
        if (targetType === 'debian' || targetType === 'ubuntu') {
          packagePath = `/var/lib/dpkg/info/${pkgName}.list`;
        } else if (targetType === 'alpine') {
          packagePath = `/lib/apk/db/installed (${pkgName})`;
        } else {
          packagePath = `${target} [${targetClass}/${pkgName}]`;
        }
      }

      findings.push({
        artifactName,
        target,
        targetClass,
        targetType,
        vulnerabilityId: vulnId,
        packageName: pkgName,
        installedVersion,
        fixedVersion,
        packagePath,
        severity,
        publishedDate,
        title,
        primaryUrl,
      });
    }
  }

  return findings;
}

/**
 * Evaluates vulnerabilities against policy, checking blocking severity, SLA, and time-limited exceptions.
 */
export function evaluateVulnerabilities({
  policy,
  findings,
  asOfDate = new Date(),
}) {
  const now = new Date(asOfDate);
  const blockingSeverities = new Set((policy.severities?.blocking || ['CRITICAL', 'HIGH']).map((s) => s.toUpperCase()));
  const fixSlaDays = policy.fixSlaDays || { CRITICAL: 7, HIGH: 14, MEDIUM: 30, LOW: 90 };
  const exceptions = Array.isArray(policy.exceptions) ? policy.exceptions : [];

  const evaluation = {
    evaluatedAt: now.toISOString(),
    totalFindings: findings.length,
    decision: 'allow',
    violationsCount: 0,
    exemptionsCount: 0,
    expiredExceptionsCount: 0,
    findings: [],
    violations: [],
    exempted: [],
    summaryBySeverity: {
      CRITICAL: 0,
      HIGH: 0,
      MEDIUM: 0,
      LOW: 0,
      UNKNOWN: 0,
    },
  };

  for (const item of findings) {
    const sev = item.severity || 'UNKNOWN';
    evaluation.summaryBySeverity[sev] = (evaluation.summaryBySeverity[sev] || 0) + 1;

    let isBlockingSeverity = blockingSeverities.has(sev);
    let isSlaBreach = false;
    let slaDaysLimit = fixSlaDays[sev] ?? null;
    let ageInDays = null;

    if (item.publishedDate) {
      const pubDate = new Date(item.publishedDate);
      if (!isNaN(pubDate.getTime())) {
        const diffMs = now.getTime() - pubDate.getTime();
        ageInDays = Math.max(0, Math.floor(diffMs / (1000 * 60 * 60 * 24)));
        if (slaDaysLimit !== null && ageInDays > slaDaysLimit) {
          isSlaBreach = true;
        }
      }
    }

    // Check exceptions matching this finding
    const matchingException = exceptions.find((exc) => {
      if (exc.vulnerabilityId !== item.vulnerabilityId) return false;
      if (exc.target && exc.target !== '*' && exc.target !== item.artifactName && !item.target.includes(exc.target)) {
        return false;
      }
      if (exc.packageName && exc.packageName !== item.packageName) {
        return false;
      }
      if (exc.packagePath && item.packagePath && exc.packagePath !== item.packagePath) {
        return false;
      }
      return true;
    });

    let status = 'allowed';
    let exceptionStatus = null;
    let exemptionReason = null;
    let exceptionId = null;

    if (matchingException) {
      exceptionId = matchingException.id;
      const expiry = new Date(matchingException.expiresAt);
      if (!isNaN(expiry.getTime()) && expiry.getTime() >= now.getTime()) {
        status = 'exempted';
        exceptionStatus = 'active';
        exemptionReason = matchingException.reason;
        evaluation.exemptionsCount++;
      } else {
        status = 'exception_expired';
        exceptionStatus = 'expired';
        exemptionReason = `Exception ${matchingException.id} expired on ${matchingException.expiresAt}`;
        evaluation.expiredExceptionsCount++;
      }
    } else if (isBlockingSeverity || isSlaBreach) {
      status = 'violation';
    }

    const processedFinding = {
      ...item,
      ageInDays,
      slaDaysLimit,
      isSlaBreach,
      isBlockingSeverity,
      status,
      exceptionId,
      exceptionStatus,
      exemptionReason,
    };

    evaluation.findings.push(processedFinding);

    if (status === 'violation' || status === 'exception_expired') {
      evaluation.violationsCount++;
      evaluation.violations.push(processedFinding);
    } else if (status === 'exempted') {
      evaluation.exempted.push(processedFinding);
    }
  }

  evaluation.decision = evaluation.violationsCount > 0 ? 'deny' : 'allow';
  return evaluation;
}

/**
 * Generate human-readable console report.
 */
export function formatReport(evaluation) {
  const lines = [];
  lines.push('================================================================================');
  lines.push('               CONTAINER IMAGE VULNERABILITY POLICY REPORT                     ');
  lines.push('================================================================================');
  lines.push(`Decision:      ${evaluation.decision.toUpperCase()}`);
  lines.push(`Evaluated at:  ${evaluation.evaluatedAt}`);
  lines.push(`Total scanned: ${evaluation.totalFindings} vulnerabilities`);
  lines.push(`Violations:    ${evaluation.violationsCount}`);
  lines.push(`Active Exempt: ${evaluation.exemptionsCount}`);
  lines.push(`Expired Excs:  ${evaluation.expiredExceptionsCount}`);
  lines.push('--------------------------------------------------------------------------------');
  lines.push('Severities: ' + Object.entries(evaluation.summaryBySeverity).map(([k, v]) => `${k}:${v}`).join(' '));
  lines.push('================================================================================');

  if (evaluation.violations.length > 0) {
    lines.push('\n[!] POLICY VIOLATIONS (FAIL GATES):');
    for (const v of evaluation.violations) {
      const slaNote = v.isSlaBreach ? ` [SLA EXCEEDED: ${v.ageInDays}d > ${v.slaDaysLimit}d]` : '';
      const expNote = v.status === 'exception_expired' ? ` [${v.exemptionReason}]` : '';
      lines.push(` - [${v.severity}] ${v.vulnerabilityId} in ${v.packageName} (${v.installedVersion})`);
      lines.push(`   Image target: ${v.target}`);
      lines.push(`   Package Path: ${v.packagePath}`);
      if (v.fixedVersion) lines.push(`   Fixed version: ${v.fixedVersion}`);
      if (slaNote) lines.push(`   SLA Status: ${slaNote.trim()}`);
      if (expNote) lines.push(`   Exception:  ${expNote.trim()}`);
    }
  }

  if (evaluation.exempted.length > 0) {
    lines.push('\n[*] ACTIVE EXCEPTIONS (TIME-LIMITED & AUDITED):');
    for (const e of evaluation.exempted) {
      lines.push(` - [EXEMPTED] ${e.vulnerabilityId} in ${e.packageName} (${e.installedVersion})`);
      lines.push(`   Exception ID: ${e.exceptionId}`);
      lines.push(`   Package Path: ${e.packagePath}`);
      lines.push(`   Reason:       ${e.exemptionReason}`);
    }
  }

  lines.push('================================================================================\n');
  return lines.join('\n');
}

/**
 * Load and validate container runtime policy configuration.
 */
export function loadRuntimePolicy(policyPath = DEFAULT_RUNTIME_POLICY_PATH) {
  if (!fs.existsSync(policyPath)) {
    throw new Error(`Container runtime policy not found at: ${policyPath}`);
  }
  const policy = JSON.parse(fs.readFileSync(policyPath, 'utf8'));

  if (!policy.user || typeof policy.user !== 'object') {
    throw new Error('Runtime policy must define user requirements');
  }
  if (!Array.isArray(policy.approvedBaseImages)) {
    throw new Error('Runtime policy must define approvedBaseImages array');
  }
  if (!policy.network || typeof policy.network !== 'object') {
    throw new Error('Runtime policy must define network exposure requirements');
  }

  return policy;
}

/**
 * Normalizes an image config (Docker/OCI inspect output or plain config object)
 * into a flat runtime description used by the policy validator.
 */
export function extractRuntimeConfig(imageData, defaultImageName = 'unknown-image') {
  const config = imageData?.Config || imageData?.config || imageData || {};
  const imageName = imageData?.RepoTags?.[0] || imageData?.Name || imageData?.image || defaultImageName;

  const rawUser = config.User ?? config.user ?? '';
  const userString = String(rawUser).trim();
  let user = '';
  let group = null;
  if (userString) {
    const [u, g] = userString.split(':');
    user = u;
    group = g ?? null;
  }

  const hostConfig = imageData?.HostConfig || imageData?.hostConfig || {};
  const capAdd = [...(hostConfig.CapAdd || config.CapAdd || [])];
  const capDrop = [...(hostConfig.CapDrop || config.CapDrop || [])];
  const privileged = Boolean(hostConfig.Privileged ?? config.Privileged ?? false);
  const readOnlyRootfs = Boolean(hostConfig.ReadonlyRootfs ?? config.ReadonlyRootfs ?? false);

  const exposedPorts = Object.keys(config.ExposedPorts || imageData?.ExposedPorts || {});
  const publishedPorts = (hostConfig.PortBindings
    ? Object.entries(hostConfig.PortBindings).flatMap(([containerPort, bindings]) =>
        (bindings || []).map((b) => `${b.HostIp || '0.0.0.0'}:${b.HostPort || ''}->${containerPort}`))
    : []);

  const writablePaths = [];
  if (Array.isArray(config.WritablePaths)) writablePaths.push(...config.WritablePaths);
  if (Array.isArray(hostConfig.WritablePaths)) writablePaths.push(...hostConfig.WritablePaths);
  if (Array.isArray(imageData?.WritablePaths)) writablePaths.push(...imageData.WritablePaths);

  const labels = config.Labels || imageData?.Labels || {};
  const baseImage = labels['org.opencontainers.image.base.name']
    || labels['base.image']
    || imageData?.BaseImage
    || null;

  return {
    imageName,
    user,
    group,
    rawUser: userString,
    capAdd,
    capDrop,
    privileged,
    readOnlyRootfs,
    exposedPorts,
    publishedPorts,
    writablePaths,
    baseImage,
    labels,
  };
}

/**
 * Evaluates a container runtime configuration against the runtime policy.
 * Checks effective user, capabilities, writable paths, network exposure and base inventory.
 */
export function evaluateRuntimePolicy({ policy, runtimeConfig }) {
  const violations = [];
  const checks = [];

  const addViolation = (rule, message, remediation) => {
    violations.push({ rule, message, remediation });
  };

  // 1. Effective user must be non-root.
  const userPolicy = policy.user || {};
  const requireNonRoot = userPolicy.requireNonRoot !== false;
  const disallowedUsers = new Set((userPolicy.disallowedUsers || ['root', '0']).map(String));
  const effectiveUser = runtimeConfig.user || '';
  const isRootUser = effectiveUser === '' || disallowedUsers.has(effectiveUser);
  if (requireNonRoot && isRootUser) {
    addViolation(
      'user.non-root',
      `Image runs as root or an unspecified user (effective user: "${runtimeConfig.rawUser || '<unset>'}").`,
      'Set a non-root USER in the Dockerfile (e.g. USER 10001:10001) and avoid running as UID 0.',
    );
  }
  checks.push({ rule: 'user.non-root', passed: !(requireNonRoot && isRootUser) });

  // 2. Privileged mode must be disabled.
  if (runtimeConfig.privileged) {
    addViolation(
      'capabilities.privileged',
      'Container is configured with privileged mode enabled.',
      'Remove --privileged / Privileged: true from the container configuration.',
    );
  }
  checks.push({ rule: 'capabilities.privileged', passed: !runtimeConfig.privileged });

  // 3. Capabilities: required drops must be present, no disallowed adds.
  const capPolicy = policy.capabilities || {};
  const requiredDrops = (capPolicy.requireDrop || ['ALL']).map((c) => c.toUpperCase());
  const dropped = new Set(runtimeConfig.capDrop.map((c) => c.toUpperCase()));
  const missingDrops = requiredDrops.filter((c) => !dropped.has(c));
  if (missingDrops.length > 0) {
    addViolation(
      'capabilities.drop',
      `Container does not drop required capabilities: ${missingDrops.join(', ')}.`,
      `Add CapDrop: [${requiredDrops.map((c) => `"${c}"`).join(', ')}] to the container configuration.`,
    );
  }
  checks.push({ rule: 'capabilities.drop', passed: missingDrops.length === 0 });

  const disallowedAdds = new Set((capPolicy.disallowAdd || ['ALL', 'SYS_ADMIN', 'NET_ADMIN', 'SYS_PTRACE']).map((c) => c.toUpperCase()));
  const forbiddenAdds = runtimeConfig.capAdd.filter((c) => disallowedAdds.has(c.toUpperCase()));
  if (forbiddenAdds.length > 0) {
    addViolation(
      'capabilities.add',
      `Container adds disallowed capabilities: ${forbiddenAdds.join(', ')}.`,
      'Remove the listed capabilities from CapAdd or request an approved policy exception.',
    );
  }
  checks.push({ rule: 'capabilities.add', passed: forbiddenAdds.length === 0 });

  // 4. Writable paths must be restricted to approved locations.
  const writablePolicy = policy.writablePaths || {};
  const requireReadOnlyRootfs = writablePolicy.requireReadOnlyRootfs === true;
  if (requireReadOnlyRootfs && !runtimeConfig.readOnlyRootfs) {
    addViolation(
      'writablePaths.readOnlyRootfs',
      'Container root filesystem is writable; policy requires a read-only root filesystem.',
      'Set ReadonlyRootfs: true and mount explicit writable volumes for required paths.',
    );
  }
  checks.push({ rule: 'writablePaths.readOnlyRootfs', passed: !requireReadOnlyRootfs || runtimeConfig.readOnlyRootfs });

  const allowedWritable = Array.isArray(writablePolicy.allowed) ? writablePolicy.allowed : [];
  const disallowedWritable = runtimeConfig.writablePaths.filter((p) => {
    if (allowedWritable.length === 0) return true;
    return !allowedWritable.some((allowed) => p === allowed || p.startsWith(allowed.endsWith('/') ? allowed : `${allowed}/`));
  });
  if (disallowedWritable.length > 0) {
    addViolation(
      'writablePaths.allowed',
      `Container writes to paths outside the approved list: ${disallowedWritable.join(', ')}.`,
      `Restrict writable mounts to: ${allowedWritable.join(', ') || '<none configured>'}.`,
    );
  }
  checks.push({ rule: 'writablePaths.allowed', passed: disallowedWritable.length === 0 });

  // 5. Network exposure must match expected policy.
  const networkPolicy = policy.network || {};
  const allowedExposedPorts = new Set((networkPolicy.allowedExposedPorts || []).map(String));
  const unexpectedPorts = runtimeConfig.exposedPorts.filter((p) => !allowedExposedPorts.has(String(p)));
  if (unexpectedPorts.length > 0) {
    addViolation(
      'network.exposedPorts',
      `Container exposes ports not approved by policy: ${unexpectedPorts.join(', ')}.`,
      `Remove EXPOSE entries for unapproved ports or update the approved list in the runtime policy.`,
    );
  }
  checks.push({ rule: 'network.exposedPorts', passed: unexpectedPorts.length === 0 });

  const disallowPublicBindings = networkPolicy.disallowPublicBindings !== false;
  const publicBindings = runtimeConfig.publishedPorts.filter((b) => {
    const hostIp = b.split(':')[0];
    return hostIp === '0.0.0.0' || hostIp === '::' || hostIp === '';
  });
  if (disallowPublicBindings && publicBindings.length > 0) {
    addViolation(
      'network.publicBindings',
      `Container publishes ports on all interfaces: ${publicBindings.join(', ')}.`,
      'Bind published ports to a specific internal interface (e.g. 127.0.0.1) or remove the binding.',
    );
  }
  checks.push({ rule: 'network.publicBindings', passed: !disallowPublicBindings || publicBindings.length === 0 });

  // 6. Base image must be in the approved inventory.
  const approvedBaseImages = policy.approvedBaseImages || [];
  const baseImage = runtimeConfig.baseImage || '';
  const baseApproved = baseImage && approvedBaseImages.some((approved) => {
    if (approved === baseImage) return true;
    if (approved.endsWith('*')) return baseImage.startsWith(approved.slice(0, -1));
    return false;
  });
  if (!baseApproved) {
    addViolation(
      'baseImage.approved',
      `Base image "${baseImage || '<unknown>'}" is not in the approved base image inventory.`,
      `Use an approved base image (${approvedBaseImages.join(', ') || '<none configured>'}) or add it to the policy after review.`,
    );
  }
  checks.push({ rule: 'baseImage.approved', passed: Boolean(baseApproved) });

  return {
    imageName: runtimeConfig.imageName,
    decision: violations.length > 0 ? 'deny' : 'allow',
    violationsCount: violations.length,
    violations,
    checks,
  };
}

/**
 * Generate human-readable runtime policy report.
 */
export function formatRuntimeReport(evaluation) {
  const lines = [];
  lines.push('================================================================================');
  lines.push('               CONTAINER RUNTIME POLICY REPORT                                  ');
  lines.push('================================================================================');
  lines.push(`Image:         ${evaluation.imageName}`);
  lines.push(`Decision:      ${evaluation.decision.toUpperCase()}`);
  lines.push(`Violations:    ${evaluation.violationsCount}`);
  lines.push('--------------------------------------------------------------------------------');
  for (const check of evaluation.checks) {
    lines.push(` [${check.passed ? 'PASS' : 'FAIL'}] ${check.rule}`);
  }
  lines.push('================================================================================');
  if (evaluation.violations.length > 0) {
    lines.push('\n[!] RUNTIME POLICY VIOLATIONS (FAIL GATES):');
    for (const v of evaluation.violations) {
      lines.push(` - ${v.rule}: ${v.message}`);
      lines.push(`   Remediation: ${v.remediation}`);
    }
  }
  lines.push('================================================================================\n');
  return lines.join('\n');
}

/**
 * Main CLI entry point.
 */
function arg(name) {
  const i = process.argv.indexOf(`--${name}`);
  if (i >= 0 && process.argv[i + 1]) return process.argv[i + 1];
  return undefined;
}

export function runRuntimeCli() {
  const policyFile = arg('runtime-policy') || DEFAULT_RUNTIME_POLICY_PATH;
  const configFile = arg('runtime-config');
  const configDir = arg('runtime-configs');

  let policy;
  try {
    policy = loadRuntimePolicy(policyFile);
  } catch (err) {
    console.error(`FAIL: Unable to load runtime policy: ${err.message}`);
    process.exit(1);
  }

  const configPaths = [];
  if (configFile) {
    configPaths.push(configFile);
  } else if (configDir && fs.existsSync(configDir)) {
    for (const entry of fs.readdirSync(configDir)) {
      if (entry.endsWith('.json')) {
        configPaths.push(path.join(configDir, entry));
      }
    }
  } else {
    console.error('Error: specify --runtime-config <file.json> or --runtime-configs <dir>');
    process.exit(2);
  }

  let anyDenied = false;
  let totalViolations = 0;
  for (const p of configPaths) {
    let data;
    try {
      data = JSON.parse(fs.readFileSync(p, 'utf8'));
    } catch (err) {
      console.error(`Error reading runtime config ${p}: ${err.message}`);
      process.exit(1);
    }
    const runtimeConfig = extractRuntimeConfig(data, path.basename(p, '.json'));
    const evaluation = evaluateRuntimePolicy({ policy, runtimeConfig });
    const reportOutput = formatRuntimeReport(evaluation);
    console.log(reportOutput);
    if (process.env.GITHUB_STEP_SUMMARY) {
      try {
        fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `\`\`\`\n${reportOutput}\n\`\`\`\n`);
      } catch {}
    }
    if (evaluation.decision === 'deny') {
      anyDenied = true;
      totalViolations += evaluation.violationsCount;
    }
  }

  if (anyDenied) {
    console.error(`FAIL: Container runtime policy gate failed with ${totalViolations} violation(s).`);
    process.exit(1);
  }

  console.log('SUCCESS: Container runtime policy gate passed.');
  process.exit(0);
}

export function runCli() {
  if (process.argv.includes('--runtime-config') || process.argv.includes('--runtime-configs')) {
    return runRuntimeCli();
  }
  const policyFile = arg('policy') || DEFAULT_POLICY_PATH;
  const reportsDir = arg('reports');
  const reportFile = arg('report');
  const asOf = arg('as-of');

  let policy;
  try {
    policy = loadPolicy(policyFile);
  } catch (err) {
    console.error(`FAIL: Unable to load policy: ${err.message}`);
    process.exit(1);
  }

  const reportPaths = [];
  if (reportFile) {
    reportPaths.push(reportFile);
  } else if (reportsDir && fs.existsSync(reportsDir)) {
    const entries = fs.readdirSync(reportsDir);
    for (const entry of entries) {
      if (entry.endsWith('.json')) {
        reportPaths.push(path.join(reportsDir, entry));
      }
    }
  } else {
    console.error('Error: specify --report <file.json> or --reports <dir>');
    process.exit(2);
  }

  let allFindings = [];
  for (const p of reportPaths) {
    try {
      const data = JSON.parse(fs.readFileSync(p, 'utf8'));
      const artifactName = path.basename(p, '.json');
      const findings = extractFindings(data, artifactName);
      allFindings = allFindings.concat(findings);
    } catch (err) {
      console.error(`Error reading scan report ${p}: ${err.message}`);
      process.exit(1);
    }
  }

  const evaluation = evaluateVulnerabilities({
    policy,
    findings: allFindings,
    asOfDate: asOf ? new Date(asOf) : new Date(),
  });

  const reportOutput = formatReport(evaluation);
  console.log(reportOutput);

  if (process.env.GITHUB_STEP_SUMMARY) {
    try {
      fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `\`\`\`\n${reportOutput}\n\`\`\`\n`);
    } catch {}
  }

  if (evaluation.decision === 'deny') {
    console.error(`FAIL: Container vulnerability policy gate failed with ${evaluation.violationsCount} violation(s).`);
    process.exit(1);
  }

  console.log('SUCCESS: Container vulnerability policy gate passed.');
  process.exit(0);
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  runCli();
}
