/**
 * Deployment-manifest verification.
 *
 * Issue #450 — Map contract errors to actionable recovery steps.
 *
 * The manifest pins the expected contract ID and network for each
 * deployment environment. `verifyContractIdentity` compares the app's
 * runtime configuration against the manifest and returns a diagnostic
 * when they differ.  Mutations must stay disabled until the check passes.
 *
 * Returning `null` means the identity is verified and mutations are safe.
 */

import type {
  ContractIdentityDiagnostic,
  ContractIdentityKind,
} from "@/lib/contractIdentity";

export type { ContractIdentityDiagnostic };

/**
 * Provenance attestation for a deployment artifact (issue #490).
 *
 * A deployment may only be promoted when the artifact's signature, source
 * revision, builder identity, and policy all match the pinned manifest.
 * Every field is required; a missing attestation blocks promotion.
 */
export interface DeploymentAttestation {
  /** Signature over the artifact digest, e.g. `sha256-<hex>` or a sigstore bundle ref. */
  signature: string;
  /** Source revision (commit SHA) the artifact was built from. */
  sourceRevision: string;
  /** Identity of the builder that produced the artifact (e.g. CI workflow ref). */
  builderIdentity: string;
  /** Policy identifier the artifact was evaluated against. */
  policy: string;
  /** Digest of the artifact that was signed. */
  artifactDigest: string;
}

/**
 * Reference to the versioned client release manifest that this deployment
 * was built against.  The release manifest is published per package version
 * and retained historically so deployments remain reproducible.
 */
export interface ReleaseManifestReference {
  /** Semver package version of the client that produced this deployment. */
  packageVersion: string;
  /** Supported contract/API range, e.g. `>=1.0.0 <2.0.0`. */
  contractRange: string;
  /** Schema revision the client expects the backend/contract to expose. */
  schemaRevision: string;
  /** Content hash (e.g. sha256-<hex>) of the referenced release manifest. */
  hash: string;
}

/** Shape of a versioned deployment manifest file. */
export interface DeploymentManifest {
  version: number;
  network: string;
  contractId: string;
  /** ISO-8601 timestamp of the last deployment. */
  deployedAt: string;
  /** Optional reference to the versioned client release manifest. */
  release?: ReleaseManifestReference;
  /** Optional provenance attestation; required when attestation enforcement is on. */
  attestation?: DeploymentAttestation;
}

/** URL of the pinned manifest; override per environment. */
const MANIFEST_URL =
  process.env.NEXT_PUBLIC_DEPLOYMENT_MANIFEST_URL ??
  "/deployment-manifest.json";

/** Seconds before a successfully loaded manifest is considered stale. */
const MANIFEST_MAX_AGE_SECONDS = 60 * 60 * 24; // 24 hours

function isNonEmptyString(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function isReleaseManifestReference(
  value: unknown,
): value is ReleaseManifestReference {
  if (!value || typeof value !== "object") return false;
  const v = value as Record<string, unknown>;
  return (
    isNonEmptyString(v.packageVersion) &&
    isNonEmptyString(v.contractRange) &&
    isNonEmptyString(v.schemaRevision) &&
    isNonEmptyString(v.hash)
  );
}

function isDeploymentAttestation(
  value: unknown,
): value is DeploymentAttestation {
  if (!value || typeof value !== "object") return false;
  const v = value as Record<string, unknown>;
  return (
    isNonEmptyString(v.signature) &&
    isNonEmptyString(v.sourceRevision) &&
    isNonEmptyString(v.builderIdentity) &&
    isNonEmptyString(v.policy) &&
    isNonEmptyString(v.artifactDigest)
  );
}

function isManifest(value: unknown): value is DeploymentManifest {
  if (!value || typeof value !== "object") return false;
  const v = value as Record<string, unknown>;
  return (
    v.version === 1 &&
    isNonEmptyString(v.network) &&
    isNonEmptyString(v.contractId) &&
    typeof v.deployedAt === "string" &&
    (v.release === undefined || isReleaseManifestReference(v.release)) &&
    (v.attestation === undefined || isDeploymentAttestation(v.attestation))
  );
}

/**
 * Expected provenance values supplied by the deployment environment.  When a
 * value is configured it must match the manifest attestation exactly.
 */
export interface ExpectedProvenance {
  sourceRevision?: string | null;
  builderIdentity?: string | null;
  policy?: string | null;
  artifactDigest?: string | null;
}

function readExpectedProvenance(): ExpectedProvenance {
  return {
    sourceRevision: process.env.NEXT_PUBLIC_SOURCE_REVISION ?? null,
    builderIdentity: process.env.NEXT_PUBLIC_BUILDER_IDENTITY ?? null,
    policy: process.env.NEXT_PUBLIC_ATTESTATION_POLICY ?? null,
    artifactDigest: process.env.NEXT_PUBLIC_ARTIFACT_DIGEST ?? null,
  };
}

/**
 * Verify the manifest's provenance attestation against the expected values.
 *
 * Returns `null` when the attestation is present and matches.  Returns a
 * diagnostic when the attestation is missing, malformed, or mismatched.
 * Exported for focused unit testing.
 */
export function verifyAttestation(
  attestation: DeploymentAttestation | undefined,
  expected: ExpectedProvenance = readExpectedProvenance(),
): ContractIdentityDiagnostic | null {
  if (!attestation) {
    return manifestDiagnostic(
      "UNAVAILABLE",
      "The deployment manifest has no provenance attestation. Promotion is blocked until a signed attestation is published.",
    );
  }

  if (!isDeploymentAttestation(attestation)) {
    return manifestDiagnostic(
      "UNAVAILABLE",
      "The deployment manifest attestation is malformed (missing signature, source revision, builder identity, policy, or artifact digest). Promotion is blocked.",
    );
  }

  const checks: Array<{
    label: string;
    expected: string | null | undefined;
    actual: string;
  }> = [
    {
      label: "source revision",
      expected: expected.sourceRevision,
      actual: attestation.sourceRevision,
    },
    {
      label: "builder identity",
      expected: expected.builderIdentity,
      actual: attestation.builderIdentity,
    },
    {
      label: "attestation policy",
      expected: expected.policy,
      actual: attestation.policy,
    },
    {
      label: "artifact digest",
      expected: expected.artifactDigest,
      actual: attestation.artifactDigest,
    },
  ];

  for (const check of checks) {
    if (check.expected?.trim() && check.expected.trim() !== check.actual.trim()) {
      return manifestDiagnostic(
        "MISMATCH",
        `The deployment manifest ${check.label} (${check.actual}) does not match the expected value (${check.expected}). Promotion is blocked.`,
      );
    }
  }

  return null;
}

/**
 * Parse a semver-ish version string into numeric parts.  Returns `null` for
 * values that are not `major.minor.patch` (optionally prefixed with `v`).
 */
function parseVersion(value: string): [number, number, number] | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(value.trim());
  if (!match) return null;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function compareVersions(
  a: [number, number, number],
  b: [number, number, number],
): number {
  for (let i = 0; i < 3; i += 1) {
    if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1;
  }
  return 0;
}

/**
 * Check whether `version` satisfies a simple range expression such as
 * `>=1.0.0 <2.0.0`, `^1.2.0`, `~1.2.0`, or an exact version.  Returns `null`
 * when the range cannot be parsed so callers can report a format error.
 */
export function satisfiesContractRange(
  version: string,
  range: string,
): boolean | null {
  const parsedVersion = parseVersion(version);
  if (!parsedVersion) return null;

  const tokens = range.trim().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return null;

  for (const token of tokens) {
    if (token.startsWith("^") || token.startsWith("~")) {
      const base = parseVersion(token.slice(1));
      if (!base) return null;
      const cmp = compareVersions(parsedVersion, base);
      if (cmp < 0) return false;
      if (token.startsWith("^")) {
        // Caret: allow changes that do not modify the left-most non-zero part.
        const upper: [number, number, number] =
          base[0] > 0
            ? [base[0] + 1, 0, 0]
            : base[1] > 0
              ? [0, base[1] + 1, 0]
              : [0, 0, base[2] + 1];
        if (compareVersions(parsedVersion, upper) >= 0) return false;
      } else {
        // Tilde: allow patch-level changes.
        const upper: [number, number, number] = [base[0], base[1] + 1, 0];
        if (compareVersions(parsedVersion, upper) >= 0) return false;
      }
      continue;
    }

    const opMatch = /^(>=|<=|>|<|=)?(.+)$/.exec(token);
    if (!opMatch) return null;
    const op = opMatch[1] ?? "=";
    const base = parseVersion(opMatch[2]);
    if (!base) return null;
    const cmp = compareVersions(parsedVersion, base);
    const ok =
      op === ">=" ? cmp >= 0 :
      op === "<=" ? cmp <= 0 :
      op === ">" ? cmp > 0 :
      op === "<" ? cmp < 0 :
      cmp === 0;
    if (!ok) return false;
  }

  return true;
}

function manifestDiagnostic(
  kind: ContractIdentityKind,
  message: string,
  details?: Partial<
    Pick<
      ContractIdentityDiagnostic,
      | "expectedContractId"
      | "actualContractId"
      | "expectedNetwork"
      | "actualNetwork"
    >
  >,
): ContractIdentityDiagnostic {
  return { kind, message, ...details };
}

/**
 * Load and verify the deployment manifest.
 *
 * Returns `null` when identity is confirmed.  Returns a
 * `ContractIdentityDiagnostic` for every failure case — the caller must
 * treat any non-null return as a reason to block mutations.
 */
export async function verifyContractIdentity(): Promise<ContractIdentityDiagnostic | null> {
  const configuredContractId =
    process.env.NEXT_PUBLIC_CONTRACT_ID ?? null;
  const configuredNetwork =
    process.env.NEXT_PUBLIC_STELLAR_NETWORK ?? "TESTNET";

  if (!configuredContractId?.trim()) {
    return manifestDiagnostic("UNAVAILABLE", "The contract ID is not configured. Contract identity is unverified.");
  }

  let manifest: DeploymentManifest;
  try {
    const res = await fetch(MANIFEST_URL, {
      cache: "no-store",
      headers: { Accept: "application/json" },
    });
    if (!res.ok) {
      return manifestDiagnostic(
        "UNAVAILABLE",
        "Deployment manifest could not be loaded. Contract identity is unverified.",
        { expectedContractId: configuredContractId, actualNetwork: configuredNetwork },
      );
    }
    const body: unknown = await res.json();
    if (!isManifest(body)) {
      return manifestDiagnostic(
        "UNAVAILABLE",
        "Deployment manifest has an unexpected format. Contract identity is unverified.",
        { expectedContractId: configuredContractId, actualNetwork: configuredNetwork },
      );
    }
    manifest = body;
  } catch {
    return manifestDiagnostic(
      "UNAVAILABLE",
      "Deployment manifest could not be loaded. Contract identity is unverified.",
      { expectedContractId: configuredContractId, actualNetwork: configuredNetwork },
    );
  }

  // Staleness check.
  const deployedAt = Date.parse(manifest.deployedAt);
  if (
    !Number.isFinite(deployedAt) ||
    deployedAt > Date.now() ||
    Date.now() - deployedAt > MANIFEST_MAX_AGE_SECONDS * 1_000
  ) {
    return manifestDiagnostic(
      "STALE_MANIFEST",
      "The deployment manifest timestamp is invalid or outside the last 24 hours. Verify the deployment and refresh the manifest before submitting transactions.",
      {
        expectedContractId: manifest.contractId,
        actualContractId: configuredContractId,
        expectedNetwork: manifest.network,
        actualNetwork: configuredNetwork,
      },
    );
  }

  // Contract-ID mismatch.
  if (
    configuredContractId &&
    manifest.contractId &&
    configuredContractId !== manifest.contractId
  ) {
    return manifestDiagnostic(
      "MISMATCH",
      `The configured contract ID does not match the pinned manifest. Expected ${manifest.contractId}, got ${configuredContractId}.`,
      {
        expectedContractId: manifest.contractId,
        actualContractId: configuredContractId,
        expectedNetwork: manifest.network,
        actualNetwork: configuredNetwork,
      },
    );
  }

  // Network mismatch.
  const normalize = (network: string) => {
    const value = network.trim().toUpperCase();
    return value === "MAINNET" ? "PUBLIC" : value;
  };
  const normalizedConfigured = normalize(configuredNetwork);
  const normalizedManifest = normalize(manifest.network);
  if (normalizedConfigured !== normalizedManifest) {
    return manifestDiagnostic(
      "MISMATCH",
      `The configured network (${configuredNetwork}) does not match the deployment manifest (${manifest.network}).`,
      {
        expectedContractId: manifest.contractId,
        actualContractId: configuredContractId,
        expectedNetwork: manifest.network,
        actualNetwork: configuredNetwork,
      },
    );
  }

  // Provenance attestation checks (issue #490).  Promotion is blocked when
  // the attestation is missing, malformed, or mismatched.
  const attestationFailure = verifyAttestation(manifest.attestation);
  if (attestationFailure) {
    return {
      ...attestationFailure,
      expectedContractId: manifest.contractId,
      actualContractId: configuredContractId,
      expectedNetwork: manifest.network,
      actualNetwork: configuredNetwork,
    };
  }

  // Release manifest reference checks (package version, contract range,
  // schema revision, hash).  Only enforced when the manifest pins a release.
  if (manifest.release) {
    const release = manifest.release;
    const configuredVersion =
      process.env.NEXT_PUBLIC_APP_VERSION ?? null;
    const configuredSchemaRevision =
      process.env.NEXT_PUBLIC_SCHEMA_REVISION ?? null;

    if (configuredVersion?.trim()) {
      const satisfies = satisfiesContractRange(
        configuredVersion,
        release.contractRange,
      );
      if (satisfies === null) {
        return manifestDiagnostic(
          "UNAVAILABLE",
          `The release manifest contract range (${release.contractRange}) or client version (${configuredVersion}) is malformed. Contract identity is unverified.`,
          {
            expectedContractId: manifest.contractId,
            actualContractId: configuredContractId,
            expectedNetwork: manifest.network,
            actualNetwork: configuredNetwork,
          },
        );
      }
      if (!satisfies) {
        return manifestDiagnostic(
          "MISMATCH",
          `The client version (${configuredVersion}) is outside the supported contract range (${release.contractRange}) pinned by the release manifest.`,
          {
            expectedContractId: manifest.contractId,
            actualContractId: configuredContractId,
            expectedNetwork: manifest.network,
            actualNetwork: configuredNetwork,
          },
        );
      }
    }

    if (
      configuredSchemaRevision?.trim() &&
      configuredSchemaRevision.trim() !== release.schemaRevision.trim()
    ) {
      return manifestDiagnostic(
        "MISMATCH",
        `The configured schema revision (${configuredSchemaRevision}) does not match the release manifest (${release.schemaRevision}).`,
        {
          expectedContractId: manifest.contractId,
          actualContractId: configuredContractId,
          expectedNetwork: manifest.network,
          actualNetwork: configuredNetwork,
        },
      );
    }
  }

  return null;
}
