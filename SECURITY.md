# Security Policy

## Reporting a Vulnerability

Please report security vulnerabilities privately via GitHub Security Advisories for this repository. Do not open public issues for suspected vulnerabilities. Include reproduction steps, affected versions, and impact where possible.

## Runtime Secret Delivery (Workload Identity)

Runtime secrets must be delivered through workload identity rather than embedded in instance user data, environment files, or Terraform outputs.

### Invariants

- **No secrets in user data or Terraform outputs.** Instance user data, launch templates, and Terraform state/outputs must not contain credentials, tokens, or private keys. Secrets are fetched at runtime by the workload using its identity.
- **Least-privilege role boundaries.** Each workload assumes a dedicated role scoped to only the secrets it requires. Roles must not be shared across workloads, and secret read permissions must be restricted to specific secret ARNs/paths rather than wildcards.
- **Rotation without unsafe restarts.** Secrets must be retrievable on demand (or refreshed via a supported rotation mechanism) so credentials can be rotated without restarting or redeploying workloads. Consumers must handle rotated credentials gracefully and must not cache secrets indefinitely.

### Validation

- Automated tests should assert that rendered user data and Terraform outputs contain no secret material.
- Tests should verify role policies grant only the minimum required secret access.
- Tests should cover rotation behavior, including credential refresh and failure handling when a secret is unavailable.

### Migration Notes

Existing deployments that embed secrets in user data or outputs should migrate to workload identity delivery. Rotate any secrets that were previously exposed in user data or Terraform state, since those values must be treated as compromised.

### Local Development and Failure Semantics

- **Local behavior.** Local development must not require cloud credentials. Use a local secret provider (for example, a file-backed or in-memory provider gated behind an explicit development flag) that implements the same retrieval interface as the production workload-identity provider. Local providers must never be enabled by default in deployed environments.
- **Rotation.** Consumers must re-fetch secrets on a bounded interval or on retrieval failure, and must treat rotation as a normal event rather than an error. Long-lived in-process caches of secret material are not permitted.
- **Failure handling.** If a secret cannot be retrieved (identity unavailable, permission denied, secret missing), the workload must fail closed: refuse to start or refuse the dependent operation, emit a structured error without logging secret material, and retry with bounded backoff. It must not fall back to embedded, default, or previously cached credentials.

## Release Attestation Verification

Deployment promotion must verify artifact provenance before any artifact is promoted to a production environment.

### Invariants

- **Signature.** Every deployable artifact must carry a verifiable signature produced by the trusted build pipeline. Unsigned artifacts are rejected.
- **Source revision.** The attested source revision must match the revision being promoted. Mismatches are rejected.
- **Builder identity.** The attestation must be issued by an approved builder identity. Attestations from unknown or unapproved builders are rejected.
- **Policy.** Attestations must satisfy the repository's promotion policy (for example, required predicate type and required claims). Policy evaluation failures are rejected.
- **Fail closed.** Missing, malformed, or unverifiable provenance must block promotion. There is no override path that silently skips verification; any break-glass procedure must be explicit, audited, and documented.

### Operator Guidance

- Promotion jobs must run verification as a required gate before applying changes to a target environment.
- Verification failures must surface the specific failing check (signature, revision, builder, or policy) in CI output so operators can act on them.
- Operators must not promote artifacts built outside the approved pipeline, even if signatures are present.

### Contributor Guidance

- Changes to build, release, or promotion workflows must preserve attestation generation and verification.
- Tests must cover the rejection paths: missing attestation, bad signature, mismatched revision, unapproved builder, and policy violation.

## Container Runtime Policy

Deployed container images must be validated against a runtime policy before release.

### Policy Checks

- **Effective user.** Images must run as a non-root user, and the effective user must be declared explicitly rather than inherited implicitly.
- **Capabilities.** Containers must not request privileged mode or add capabilities beyond an allowlist; capabilities should be dropped by default.
- **Writable paths.** The root filesystem should be read-only, with writes restricted to explicitly declared, ephemeral or volume-backed paths.
- **Network exposure.** Only declared ports may be exposed, and exposure must be justified in the service definition.
- **Base inventory.** The base image and its digest must be recorded so that base image updates and known-vulnerable bases can be tracked and gated.

### Release Gates

- Policy violations must fail the release gate with an actionable message identifying the image, the violated rule, and the remediation.
- Exceptions must be explicit, time-bounded, and recorded in the repository; silent exemptions are not permitted.

### Contributor Guidance

- Changes to container definitions must keep the runtime policy checks passing.
- Tests must cover both compliant and non-compliant images, including edge cases such as an image that declares a non-root user but overrides it at runtime.

## Database Field Classification

Database fields must be classified so that access, export, logging, analytics, retention, and deletion behavior can be verified against policy.

### Classification Levels

- **Personal.** Data identifying or relating to an individual. Subject to access controls, minimization, retention limits, and deletion requests.
- **Operational.** Internal data used to run the service. Accessible to operators but excluded from public surfaces and analytics unless explicitly approved.
- **Public.** Data intended for external consumption. May be exposed through public APIs and exports.

### Required Behavior

- **API responses.** Personal fields must not be returned unless the caller is authorized and the field is required by the contract. Responses must not leak personal fields through generic serialization.
- **Exports.** Exports must apply the same classification rules as APIs and must record which fields were included.
- **Logs.** Personal fields must not be written to logs. Structured logging must redact or omit classified fields by default.
- **Analytics.** Personal fields must not flow into analytics pipelines without an approved, documented basis.
- **Retention and deletion.** Personal fields must honor configured retention periods and deletion requests across primary storage, backups, and derived stores.

### Contributor Guidance

- New or changed fields must be classified in the schema or field registry alongside the migration.
- Tests must verify that API responses, exports, logs, analytics events, retention jobs, and deletion paths respect the classification policy, including edge cases such as nested objects and error responses.

## Validation Evidence

Pull requests implementing or changing any of the controls above must include reproducible validation evidence:

- The exact commands run (for example, the test target or policy check command) and their output.
- Confirmation that validation ran locally or in CI without production secrets and without deploying to a live network.
- For policy or classification changes, a summary of the new or updated tests covering the critical invariants and failure paths.

## Supported Versions

Security fixes are applied to the latest release on the default branch.
