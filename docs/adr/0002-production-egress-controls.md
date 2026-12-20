# ADR 0002: Production Egress Controls for Service Workloads

- **Status:** Accepted
- **Owners:** `@Web3Novalabs/infra-reviewers`, `@Web3Novalabs/backend-reviewers`

## Context

Production service workloads (`predifi-backend`, `predifi-worker`) require outbound connectivity only to bounded dependencies: VPC-internal PostgreSQL (`5432`) and Redis (`6379`), VPC DNS (`53`), approved Stellar Horizon / Soroban RPC and Pyth oracle HTTPS endpoints (`443`), and AWS KMS/CloudWatch/S3 VPC endpoints (`443`). Unrestricted `0.0.0.0/0` egress increases data-exfiltration and SSRF blast radius.

## Decision & Scoped Behavior

1. **Default-Deny Workload Egress Manifest (`ops/egress-allowlist.production.json`):** Every production service workload declares explicit `(protocol, port, destination)` allowlist entries with `defaultAction: "deny"`. Wildcard protocols (`-1`) and unrestricted CIDRs (`0.0.0.0/0`, `::/0`, `*`) are rejected by `scripts/validate-egress-policy.mjs`.
2. **Two-Layer Enforcement:**
   - **L3/L4 Security Group & VPC Endpoint Layer:** Restricts database/cache ports (`5432`, `6379`) and DNS (`53`) strictly to VPC CIDRs (`10.0.0.0/8`) and routes AWS service traffic through VPC endpoints.
   - **L7 FQDN Egress Filter (AWS Network Firewall / Envoy Egress Gateway):** Restricts outbound TCP `443` SNI/Host headers to the approved Stellar RPC, Horizon, and Pyth oracle domains listed in `ops/egress-allowlist.production.json`.

## Failure Handling

- **Blocked Egress Telemetry & Alerts:** Denied outbound packets/SNI requests emit structured flow logs tagged with workload name, destination, and port so accidental omissions surface immediately during staging/audit soak.
- **RPC / Oracle Failover:** Primary and secondary Stellar RPC and oracle FQDNs are pre-allowlisted simultaneously so automatic provider failover never trips an egress block during an incident.
- **Break-Glass Audit Mode:** Supports a time-bounded `audit` (log-only) mode during emergency incident response without deleting the allowlist manifest, reverting to `enforce` once validated via PR.

## Compatibility & Staged Rollout

- **Local & Staging Compatibility:** Local Docker Compose (`docker-compose.yml`) remains unrestricted for developer productivity. Staging runs `audit` mode for 7 days of clean flow logs before enabling `enforce` in production.
- **Policy Verification:** Run `node scripts/validate-egress-policy.mjs` to validate changes to `ops/egress-allowlist.production.json`.
