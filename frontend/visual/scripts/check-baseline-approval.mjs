#!/usr/bin/env node
/**
 * Blocks unapproved baseline changes.
 *
 * A visual change is only legitimate when a reviewer has looked at the new
 * images. CI therefore fails if a pull request touches
 * `frontend/visual/baselines/**` without the `visual-baseline-approved` label.
 * Regenerating baselines locally is still allowed; the guard only runs in CI
 * where the label is available.
 */
import { execFileSync } from "node:child_process";

const BASELINE_PREFIX = "frontend/visual/baselines/";

function changedBaselines(baseRef) {
  const output = execFileSync("git", ["diff", "--name-only", `${baseRef}...HEAD`], {
    encoding: "utf8",
  });
  return output
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.startsWith(BASELINE_PREFIX));
}

const baseRef = process.env.VISUAL_BASELINE_BASE_REF || process.env.GITHUB_BASE_REF;

if (!baseRef) {
  console.log("No base ref provided; skipping baseline approval check.");
  process.exit(0);
}

const comparisonRef = baseRef.startsWith("origin/") ? baseRef : `origin/${baseRef}`;
const changed = changedBaselines(comparisonRef);

if (changed.length === 0) {
  console.log("No baseline changes; approval check passed.");
  process.exit(0);
}

if (process.env.VISUAL_BASELINE_APPROVED === "true") {
  console.log(`Approved baseline changes (${changed.length} file(s)).`);
  process.exit(0);
}

console.error(
  [
    "Visual baselines changed without approval:",
    ...changed.map((file) => `  - ${file}`),
    "",
    "Review the actual/expected/diff images in the workflow artifact, then add",
    "the `visual-baseline-approved` label to this pull request and re-run the",
    "Visual Regression workflow.",
  ].join("\n"),
);
process.exit(1);
