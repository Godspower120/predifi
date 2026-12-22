#!/usr/bin/env node
/**
 * Privacy review gate for telemetry changes (#497).
 * Scans telemetry source files for disallowed raw PII field names.
 */
import { existsSync, readFileSync } from "node:fs";

const TELEMETRY_FILES = [
  "backend/src/telemetry.rs",
  "backend/src/deprecation_telemetry.rs",
  "backend/src/metrics.rs",
];

const DISALLOWED_PII_PATTERNS = [
  /\bemail\b/i,
  /\bip_address\b/i,
  /\bphone_number\b/i,
  /\bssn\b/i,
  /\bpassword\b/i,
];

const ALLOWLIST_MARKER = "privacy-reviewed:";
const violations = [];

for (const file of TELEMETRY_FILES) {
  if (!existsSync(file)) continue;
  const lines = readFileSync(file, "utf8").split("\n");
  lines.forEach((line, idx) => {
    if (line.includes(ALLOWLIST_MARKER) || line.trim().startsWith("//")) return;
    for (const pat of DISALLOWED_PII_PATTERNS) {
      if (pat.test(line)) {
        violations.push(`${file}:${idx + 1}: matched ${pat}`);
      }
    }
  });
}

if (violations.length > 0) {
  console.error("Telemetry privacy review gate failed:");
  for (const v of violations) {
    console.error(`  - ${v}`);
  }
  process.exit(1);
}

console.log("Telemetry privacy review gate passed.");
