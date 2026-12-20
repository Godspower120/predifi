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

## Supported Versions

Security fixes are applied to the latest release on the default branch.
