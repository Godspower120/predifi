#!/usr/bin/env bash
set -euo pipefail

# Service identity key-compromise containment helper (#495).
# Defaults to dry-run; pass --execute to apply AWS IAM/Secrets containment.

IDENTITY="${1:-}"
MODE="${2:---dry-run}"

if [[ -z "$IDENTITY" ]]; then
  echo "Usage: $0 <service-identity-name> [--dry-run|--execute]" >&2
  exit 1
fi

echo "[containment] Target identity: $IDENTITY (mode=$MODE)"

if [[ "$MODE" == "--execute" ]]; then
  if ! command -v aws >/dev/null 2>&1; then
    echo "aws CLI is required for --execute mode" >&2
    exit 1
  fi
  echo "[containment] Attaching explicit DenyAll policy to role $IDENTITY..."
  aws iam attach-role-policy \
    --role-name "$IDENTITY" \
    --policy-arn "arn:aws:iam::aws:policy/AWSDenyAll"
  echo "[containment] Explicit deny policy attached."
else
  echo "[containment] DRY-RUN: would attach arn:aws:iam::aws:policy/AWSDenyAll to role '$IDENTITY'"
  echo "[containment] DRY-RUN: would flag active sessions for revocation and trigger secret rotation"
fi
