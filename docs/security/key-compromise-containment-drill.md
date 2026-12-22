# Service Identity Key-Compromise Containment Drill

Runbook and tabletop/live containment procedure for compromised PrediFi service identities (#495).

## Scope

- GitHub Actions OIDC / IAM deployment roles
- Backend JWT / digest signing keys (`PREDIFI_SECRET_KEY`, `DIGEST_SIGNING_SECRET`)
- Soroban / Stellar operational signer keys

## Containment Steps

1. **Isolate & Revoke**: Run `scripts/contain-compromised-identity.sh <identity-id>` (dry-run by default; pass `--execute` with AWS/GitHub admin credentials) to attach an explicit deny policy or disable the compromised IAM/service identity.
2. **Rotate Credentials**: Issue new signing secrets in AWS Secrets Manager / GitHub Environment secrets and trigger rolling restart of compute instances.
3. **Verify Blast Radius**: Audit CloudTrail, application access logs, and Postgres `audit_log` for unauthorized mutations during the exposure window.
4. **Record Drill Outcome**: Log containment time-to-revoke (target `< 15m`) and follow-up action items.
