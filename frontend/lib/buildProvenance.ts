import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";

function sha256(value: string | Buffer): string {
  return createHash("sha256").update(value).digest("hex");
}

function sourceRevision(): string {
  try {
    return execFileSync("git", ["rev-parse", "HEAD"], {
      cwd: path.resolve(process.cwd()),
      encoding: "utf8",
    }).trim();
  } catch {
    return "0".repeat(40);
  }
}

function builderIdentity(): string {
  const explicit = process.env.BUILD_BUILDER_IDENTITY?.trim();
  if (explicit) {
    return explicit;
  }
  const workflow = process.env.GITHUB_WORKFLOW_REF?.trim();
  if (workflow) {
    return workflow;
  }
  const runner = process.env.GITHUB_ACTIONS === "true" ? "github-actions" : "local";
  return `${runner}:${process.env.USER ?? process.env.USERNAME ?? "unknown"}`;
}

function policyMetadata(): {
  policyId: string;
  policyVersion: string;
  policyDigest: string;
  requireAttestation: boolean;
} {
  const policyId = process.env.BUILD_POLICY_ID?.trim() || "default-release-policy";
  const policyVersion = process.env.BUILD_POLICY_VERSION?.trim() || "1";
  const policyDigest =
    process.env.BUILD_POLICY_DIGEST?.trim() || sha256(`${policyId}:${policyVersion}`);
  const requireAttestation = process.env.BUILD_REQUIRE_ATTESTATION !== "false";
  return { policyId, policyVersion, policyDigest, requireAttestation };
}

const frontendRoot = path.resolve(process.cwd());
const lockfilePath = path.join(frontendRoot, "pnpm-lock.yaml");
const lockfileHash = sha256(readFileSync(lockfilePath));
const revision = sourceRevision();
const artifactDigest = process.env.BUILD_ARTIFACT_DIGEST ?? sha256(`${revision}:${lockfileHash}`);
const buildId = sha256(`${revision}:${lockfileHash}`);
const builder = builderIdentity();
const policy = policyMetadata();

export const buildProvenance = {
  sourceRevision: revision,
  lockfileHash,
  artifactDigest,
  buildId,
  builderIdentity: builder,
  policy,
  toolchain: {
    node: process.version,
    packageManager: `pnpm@${process.env.npm_config_user_agent?.match(/pnpm\/([^\s]+)/)?.[1] ?? "unknown"}`,
  },
};

export type BuildProvenance = typeof buildProvenance;