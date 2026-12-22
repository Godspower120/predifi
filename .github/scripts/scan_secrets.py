#!/usr/bin/env python3
"""Committed credential scanner.

Reads git diff between a base and head commit and flags added lines that
match known secret signatures (private keys, API tokens, cloud credentials).

Design guarantees:
* Secret values are NEVER written to logs or to the report. Only the rule id,
  file path, line number and a fixed-length fingerprint hash are emitted.
* False positives are suppressed via an allowlist file that matches on the
  fingerprint hash (not the raw secret), so the allowlist itself never contains
  a secret value.
* Runtime secret delivery must go through workload identity, never through
  user data or Terraform outputs. Added lines that embed secrets in user data
  or Terraform output blocks are flagged with dedicated rules so the
  workload-identity boundary is enforced at review time.
"""

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, List, Optional, Tuple


# Synthetic canary value used only by --self-test. It is deliberately
# formatted like a real AWS access key but is not a valid credential.
CANARY_SECRET = "AKIAIOSFODNN7EXAMPLE12"
CANARY_LINE = f'aws_access_key_id = "{CANARY_SECRET}"'


@dataclass
class Rule:
    id: str
    description: str
    pattern: re.Pattern
    secret_group: int = 0


# Ordered by impact: private keys and high-entropy tokens first.
RULES: List[Rule] = [
    Rule(
        id="private-key-block",
        description="Private key block header",
        pattern=re.compile(
            r"-----BEGIN (?:RSA|DSA|EC|OPENSSH|PGP|ENCRYPTED) PRIVATE KEY-----"
        ),
    ),
    Rule(
        id="aws-access-key-id",
        description="AWS access key id",
        pattern=re.compile(r"\b(AKIA[0-9A-Z]{16})\b"),
        secret_group=1,
    ),
    Rule(
        id="aws-secret-access-key",
        description="AWS secret access key",
        pattern=re.compile(
            r"aws_secret_access_key\s*=\s*[\"']([A-Za-z0-9/\+]{40})[\"']"
        ),
        secret_group=1,
    ),
    Rule(
        id="github-token",
        description="GitHub personal access token",
        pattern=re.compile(r"\b(ghp_[a-zA-Z0-9]{36}|gho_[a-zA-Z0-9]{36}|ghu_[a-zA-Z0-9]{36}|ghs_[a-zA-Z0-9]{36})\b"),
        secret_group=1,
    ),
    Rule(
        id="gitlab-token",
        description="GitLab personal access token",
        pattern=re.compile(r"\b(glpat-[a-zA-Z0-9_\-]{20})\b"),
        secret_group=1,
    ),
    Rule(
        id="slack-token",
        description="Slack token",
        pattern=re.compile(r"\b(xapp-[0-9A-Za-z\-]{10}-[0-9A-Za-z\-]{10,})\b"),
        secret_group=1,
    ),
    Rule(
        id="stripe-live-key",
        description="Stripe live secret key",
        pattern=re.compile(r"\b(sk_live_[0-9a-zA-Z]{24})\b"),
        secret_group=1,
    ),
    Rule(
        id="google-api-key",
        description="Google API key",
        pattern=re.compile(r"\b(AIza[0-9A-Za-z_\-]{35})\b"),
        secret_group=1,
    ),
    Rule(
        id="private-key-inline",
        description="Inline RSA private key body",
        pattern=re.compile(
            r"-----BEGIN RSA PRIVATE KEY-----[A-Za-z0-9+/=\s]{64}"
        ),
    ),
    # Workload-identity boundary rules: secrets must not be delivered through
    # user data or Terraform outputs. These flag the delivery mechanism itself
    # so runtime secrets stay centralized behind workload identity.
    Rule(
        id="secret-in-user-data",
        description="Secret embedded in instance user data",
        pattern=re.compile(
            r"(?i)(user[_-]?data|cloud[_-]?init|metadata[_-]?startup[_-]?script)"
            r"[^\n]{0,80}(?:secret|password|token|api[_-]?key|credential)"
        ),
    ),
    Rule(
        id="secret-in-terraform-output",
        description="Secret exposed through Terraform output",
        pattern=re.compile(
            r"(?i)output\s+\"[^\"]*(?:secret|password|token|key|credential)[^\"]*\""
        ),
    ),
    # Long-lived deployment secrets: static credentials must not be baked into
    # deployment configuration. Runtime retrieval must use workload identity
    # (short-lived, role-based tokens) instead.
    Rule(
        id="long-lived-deployment-secret",
        description="Long-lived static secret in deployment configuration",
        pattern=re.compile(
            r"(?i)(?:deploy(?:ment)?|runtime|container|helm|k8s|kubernetes|ecs|lambda)"
            r"[^\n]{0,80}(?:secret|password|token|api[_-]?key|credential)"
            r"\s*[:=]\s*[\"']?[A-Za-z0-9/\+_\-]{16,}"
        ),
    ),
    Rule(
        id="static-credential-env",
        description="Static credential assigned via environment variable",
        pattern=re.compile(
            r"(?i)\b(?:AWS_SECRET_ACCESS_KEY|AWS_SESSION_TOKEN|AZURE_CLIENT_SECRET|"
            r"GOOGLE_APPLICATION_CREDENTIALS_JSON|DATABASE_PASSWORD|DB_PASSWORD|"
            r"API_SECRET|SERVICE_ACCOUNT_KEY)\b\s*[:=]\s*[\"']?[A-Za-z0-9/\+_\-]{8,}"
        ),
    ),
    Rule(
        id="secret-in-runtime-config",
        description="Secret material embedded in runtime configuration",
        pattern=re.compile(
            r"(?i)(?:env|environment|config|configmap|secret_ref|secret_value)"
            r"[^\n]{0,60}(?:secret|password|token|api[_-]?key|credential)"
            r"\s*[:=]\s*[\"'][^\"']{8,}[\"']"
        ),
    ),
    Rule(
        id="secret-in-terraform-variable-default",
        description="Secret default value in Terraform variable",
        pattern=re.compile(
            r"(?i)variable\s+\"[^\"]*(?:secret|password|token|key|credential)[^\"]*\""
            r"[^\n]{0,120}default\s*=\s*\"[^\"]{8,}\""
        ),
    ),
]


# Patterns that indicate workload-identity-compliant secret retrieval. These
# are used by the self-test to confirm compliant configurations are not
# flagged, and to document the supported retrieval mechanisms.
WORKLOAD_IDENTITY_PATTERNS = (
    "workload_identity",
    "WorkloadIdentity",
    "oidc",
    "OIDC",
    "assume_role_with_web_identity",
    "get_secret_value",
    "secretsmanager",
    "SecretManager",
    "keyvault",
    "KeyVault",
    "iam.serviceAccount",
    "serviceAccountToken",
)
=======


# Paths that are known to contain non-secret fixtures (for example the
# self-test canary). These are skipped during a regular run but not during
# self-test.
FIXTURE_PATHS = {
    ".github/scripts/scan_secrets.py",
    ".github/secret-scanning/allowlist.txt",
}


def fingerprint(rule_id: str, secret: str) -> str:
    """Return a stable short hash of the secret for allowlist matching."""
    digest = hashlib.sha256(f"{rule_id}:{secret}".encode()).hexdigest()
    return digest[:16]


def load_allowlist(path: Optional[Path]) -> set:
    """Load allowlist fingerprints. Empty lines and comments are ignored."""
    allowed: set = set()
    if path is None or not path.exists():
        return allowed
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        allowed.add(stripped)
    return allowed


def iter_added_lines(base: str, head: str) -> Iterable[Tuple[str, int, str]]:
    """Yield (file_path, line_number, line_text) for lines added between base and head."""
    proc = subprocess.run(
        ["git", "diff", "--unified=0", "--no-color", base, head],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode not in (0, 1):
        print(f"git diff failed: {proc.stderr}", file=sys.stderr)
        sys.exit(2)

    current_file: Optional[str] = None
    current_line: Optional[int] = None
    for raw in proc.stdout.splitlines():
        if raw.startswith("+++ b"):
            current_file = raw[6:]
            continue
        if raw.startswith("@@"):
            match = re.search(r"\+(\d+)", raw)
            if match:
                current_line = int(match.group(1))
            continue
        if raw.startswith("+") and not raw.startswith("+++"):
            if current_file is not None and current_line is not None:
                yield current_file, current_line, raw[1:]
                current_line += 1


def scan_line(line: str, allowlist: set, skip_fixtures: bool, file_path: str) -> List[dict]:
    findings: List[dict] = []
    if not skip_fixtures and file_path in FIXTURE_PATHS:
        return findings
    for rule in RULES:
        for match in rule.pattern.finditer(line):
            secret = match.group(rule.secret_group) if rule.secret_group else match.group(0)
            if not secret:
                continue
            fp = fingerprint(rule.id, secret)
            if fp in allowlist:
                continue
            findings.append(
                {
                    "rule": rule.id,
                    "description": rule.description,
                    "fingerprint": fp,
                }
            )
    return findings


def run_scan(base: str, head: str, allowlist: set, skip_fixtures: bool) -> List[dict]:
    results: List[dict] = []
    for file_path, line_no, line in iter_added_lines(base, head):
        for finding in scan_line(line, allowlist, skip_fixtures, file_path):
            results.append(
                {
                    "file": file_path,
                    "line": line_no,
                    **finding,
                }
            )
    return results


def self_test() -> int:
    """Verify the scanner detects the canary and never leaks the raw secret."""
    findings = scan_line(CANARY_LINE, set(), True, "canary.txt")
    if not findings:
        print("self-test failed: canary not detected", file=sys.stderr)
        return 1
    serialized = json.dumps(findings)
    if CANARY_SECRET in serialized:
        print("self-test failed: raw secret leaked into report", file=sys.stderr)
        return 1
    # Allowlist suppression must work on fingerprint, not raw value.
    fp = findings[0]["fingerprint"]
    suppressed = scan_line(CANARY_LINE, {fp}, True, "canary.txt")
    if suppressed:
        print("self-test failed: allowlist did not suppress finding", file=sys.stderr)
        return 1
    # Workload-identity boundary rules must fire on user data / TF outputs.
    if not scan_line('user_data = "secret=abc"', set(), True, "main.tf"):
        print("self-test failed: user-data rule did not fire", file=sys.stderr)
        return 1
    if not scan_line('output "db_password" { value = x }', set(), True, "main.tf"):
        print("self-test failed: terraform-output rule did not fire", file=sys.stderr)
        return 1
    # Long-lived deployment secrets and runtime config secrets must be flagged.
    if not scan_line(
        'deployment_secret = "abcdefghijklmnop1234"', set(), True, "deploy.yaml"
    ):
        print("self-test failed: long-lived deployment secret rule did not fire", file=sys.stderr)
        return 1
    if not scan_line(
        'AWS_SECRET_ACCESS_KEY=abcdefghijklmnop', set(), True, "deploy.sh"
    ):
        print("self-test failed: static credential env rule did not fire", file=sys.stderr)
        return 1
    if not scan_line(
        'env: { DB_PASSWORD: "supersecretvalue" }', set(), True, "config.yaml"
    ):
        print("self-test failed: runtime config secret rule did not fire", file=sys.stderr)
        return 1
    if not scan_line(
        'variable "db_password" { default = "supersecretvalue" }', set(), True, "main.tf"
    ):
        print("self-test failed: terraform variable default rule did not fire", file=sys.stderr)
        return 1
    # Workload-identity-compliant retrieval must NOT be flagged.
    compliant_lines = (
        'role_arn = "arn:aws:iam::123456789012:role/app" # workload_identity',
        'token = get_secret_value(secret_id="app/db")',
        'serviceAccountToken: { audience: "sts" }',
        'credentials: workload_identity',
    )
    for line in compliant_lines:
        if scan_line(line, set(), True, "deploy.yaml"):
            print(
                f"self-test failed: compliant line flagged: {line}",
                file=sys.stderr,
            )
            return 1
    print("self-test passed")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Scan git diff for committed secrets.")
    parser.add_argument("--base", help="Base commit for the diff.")
    parser.add_argument("--head", help="Head commit for the diff.")
    parser.add_argument("--allowlist", type=Path, default=None)
    parser.add_argument("--report", type=Path, default=None)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        return self_test()

    if not args.base or not args.head:
        parser.error("--base and --head are required unless --self-test is set")

    allowlist = load_allowlist(args.allowlist)
    results = run_scan(args.base, args.head, allowlist, skip_fixtures=False)

    report = {"findings": results, "count": len(results)}
    if args.report:
        args.report.write_text(json.dumps(report, indent=2), encoding="utf-8")
    else:
        print(json.dumps(report, indent=2))

    return 1 if results else 0


if __name__ == "__main__":
    sys.exit(main())
