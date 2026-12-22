#!/usr/bin/env python3
"""Validate that all user-linked data stores are documented in docs/data-inventory.md.

This script cross-references:
  - backend/migrations/*.sql            (database tables)
  - backend/src/openapi.rs              (API schemas)
  - worker payload structs              (stellar_listener, sync, indexer/worker)

against docs/data-inventory.md and fails if any table, schema, or payload is
undocumented.

It also enforces the field classification policy: every documented store must
declare a classification (personal, operational, or public) and the policy
controls for API exposure, exports, logs, analytics, retention, and deletion.
Fields declared in the inventory are checked against the columns discovered in
SQL migrations so missing or misclassified fields are reported.

Exit codes:
  0 - all stores documented and classification policy satisfied
  1 - undocumented stores, missing/misclassified fields, or policy violations
  2 - inventory file or source files missing / unreadable
"""

from __future__ import annotations

import argparse
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterable


# ---------------------------------------------------------------------------
# Data model
# ---------------------------------------------------------------------------


@dataclass
class Store:
    """A single user-linked data store discovered in source code."""

    kind: str  # "table" | "schema" | "payload"
    name: str
    source: str  # file path where it was found


@dataclass
class Report:
    documented: list[Store] = field(default_factory=list)
    undocumented: list[Store] = field(default_factory=list)
    inventory_entries: set[str] = field(default_factory=set)
    policy_violations: list[str] = field(default_factory=list)


# ---------------------------------------------------------------------------
# Field classification policy
# ---------------------------------------------------------------------------

#: Allowed classification labels for a field or store.
CLASSIFICATIONS = ("personal", "operational", "public")

#: Controls that must be declared for every store in the inventory.
POLICY_CONTROLS = ("api", "exports", "logs", "analytics", "retention", "deletion")

#: Controls that must explicitly deny or redact personal data.
_PERSONAL_DENY_CONTROLS = ("api", "exports", "logs", "analytics")

#: Values that count as an explicit deny/redact/omit for a control.
_DENY_VALUES = {"deny", "denied", "redact", "redacted", "omit", "omitted", "none", "no", "excluded"}

#: Values that count as an explicit allow for a control.
_ALLOW_VALUES = {"allow", "allowed", "yes", "included", "include", "public"}

#: Values that count as an explicit deletion/retention path.
_DELETION_VALUES = {"delete", "deleted", "cascade", "purge", "anonymize", "anonymized", "erase", "erased", "soft-delete"}

#: Values that count as an explicit retention policy.
_RETENTION_VALUES = {"retain", "retained", "ttl", "expire", "expires", "expiry", "purge", "delete", "deleted", "indefinite", "permanent"}

#: Field names that are inherently personal and must be classified as such.
_PERSONAL_FIELD_HINTS = (
    "email",
    "phone",
    "address",
    "name",
    "wallet",
    "account",
    "user_id",
    "ip",
    "password",
    "secret",
    "token",
    "kyc",
    "ssn",
    "dob",
    "birth",
)

#: Field names that are inherently operational and must be classified as such.
_OPERATIONAL_FIELD_HINTS = (
    "created_at",
    "updated_at",
    "deleted_at",
    "status",
    "state",
    "retry",
    "attempt",
    "cursor",
    "offset",
    "lock",
    "version",
    "hash",
    "checksum",
    "metric",
    "trace",
    "request_id",
    "correlation_id",
)

#: Field names that are inherently public and must be classified as such.
_PUBLIC_FIELD_HINTS = (
    "id",
    "slug",
    "code",
    "symbol",
    "label",
    "title",
    "description",
    "url",
    "public_key",
    "network",
    "asset",
    "amount",
    "price",
)


@dataclass
class FieldEntry:
    """A field declared in the inventory for a store."""

    store: str
    name: str
    classification: str
    controls: dict[str, str] = field(default_factory=dict)


@dataclass
class StorePolicy:
    """Policy metadata declared for a store in the inventory."""

    name: str
    classification: str | None = None
    controls: dict[str, str] = field(default_factory=dict)
    fields: list[FieldEntry] = field(default_factory=list)


# ---------------------------------------------------------------------------
# Discovery helpers
# ---------------------------------------------------------------------------


# Matches: CREATE TABLE [IF NOT EXISTS] [schema.]name
_CREATE_TABLE_RE = re.compile(
    r"CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?"
    r"(?:\"?[A-Za-z_][A-Za-z0-9_]*\"?\.)?"
    r"\"?([A-Za-z_][A-Za-z0-9_]*)\"?",
    re.IGNORECASE,
)

# Matches: ALTER TABLE [ONLY] [schema.]name
_ALTER_TABLE_RE = re.compile(
    r"ALTER\s+TABLE\s+(?:ONLY\s+)?"
    r"(?:\"?[A-Za-z_][A-Za-z0-9_]*\"?\.)?"
    r"\"?([A-Za-z_][A-Za-z0-9_]*)\"?",
    re.IGNORECASE,
)

# Matches: DROP TABLE [IF EXISTS] [schema.]name  (used to skip dropped tables)
_DROP_TABLE_RE = re.compile(
    r"DROP\s+TABLE\s+(?:IF\s+EXISTS\s+)?"
    r"(?:\"?[A-Za-z_][A-Za-z0-9_]*\"?\.)?"
    r"\"?([A-Za-z_][A-Za-z0-9_]*)\"?",
    re.IGNORECASE,
)

# Matches Rust struct definitions: pub struct Name { ... } or struct Name { ... }
_STRUCT_RE = re.compile(
    r"(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_][A-Za-z0-9_]*)",
)

# Matches utoipa schema registration: schema = ... or #[schema(...)] / components(schemas(...))
_OPENAPI_SCHEMA_RE = re.compile(
    r"(?:schemas?\s*\(\s*|schema\s*=\s*|#\[schema\()"
    r"([A-Za-z_][A-Za-z0-9_]*)",
)

# Matches a schema name inside components(schemas(A, B, C))
_COMPONENTS_SCHEMAS_RE = re.compile(
    r"components\s*\(\s*schemas\s*\(([^)]*)\)",
    re.IGNORECASE | re.DOTALL,
)

# Matches a markdown table row: | name | ... |
_MD_TABLE_ROW_RE = re.compile(r"^\s*\|\s*`?([A-Za-z_][A-Za-z0-9_.]*)`?\s*\|")

# Matches a markdown heading or bullet that names a store, e.g.
#   ### `users`
#   - `users` — ...
_MD_HEADING_RE = re.compile(r"^\s*#{1,6}\s+`?([A-Za-z_][A-Za-z0-9_.]*)`?\s*$")
_MD_BULLET_RE = re.compile(r"^\s*[-*]\s+`([A-Za-z_][A-Za-z0-9_.]*)`")

# Matches a classification declaration line, e.g.
#   - Classification: personal
#   Classification: operational
_CLASSIFICATION_RE = re.compile(
    r"^\s*(?:[-*]\s+)?\**classification\**\s*[:=]\s*\**([A-Za-z_]+)\**\s*$",
    re.IGNORECASE,
)

# Matches a policy control line, e.g.
#   - API: deny
#   - Exports: redact
#   - Retention: 90d
#   - Deletion: cascade
_CONTROL_RE = re.compile(
    r"^\s*(?:[-*]\s+)?\**(" + "|".join(POLICY_CONTROLS) + r")\**\s*[:=]\s*(.+?)\s*$",
    re.IGNORECASE,
)

# Matches a field declaration line, e.g.
#   - `email` (personal) — API: deny, exports: redact, logs: redact
#   - `created_at`: operational
_FIELD_RE = re.compile(
    r"^\s*[-*]\s+`([A-Za-z_][A-Za-z0-9_]*)`\s*(?:\(([A-Za-z_]+)\)|:\s*([A-Za-z_]+))?\s*(?:[—:-]\s*(.*))?$"
)

# Matches a column definition inside CREATE TABLE (...): first token of a line
_COLUMN_RE = re.compile(
    r"^\s*\"?([A-Za-z_][A-Za-z0-9_]*)\"?\s+[A-Za-z]",
    re.MULTILINE,
)

# SQL keywords that are not column names when scanning CREATE TABLE bodies.
_SQL_NON_COLUMN_KEYWORDS = {
    "primary",
    "foreign",
    "unique",
    "constraint",
    "check",
    "index",
    "key",
    "create",
    "alter",
    "drop",
    "table",
    "references",
    "on",
    "using",
    "with",
    "without",
    "if",
    "not",
    "exists",
    "and",
    "or",
    "default",
    "null",
    "generated",
    "always",
    "as",
    "identity",
    "collate",
    "deferrable",
    "initially",
    "exclude",
    "like",
    "including",
    "inherits",
    "partition",
    "of",
    "by",
    "range",
    "list",
    "hash",
}


def _read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8")
    except OSError as exc:  # pragma: no cover - defensive
        print(f"error: cannot read {path}: {exc}", file=sys.stderr)
        raise SystemExit(2)


def discover_tables(migrations_dir: Path) -> list[Store]:
    """Discover tables created by SQL migrations."""
    stores: list[Store] = []
    if not migrations_dir.is_dir():
        print(f"error: migrations directory not found: {migrations_dir}", file=sys.stderr)
        raise SystemExit(2)

    created: dict[str, Store] = {}
    dropped: set[str] = set()

    for sql_file in sorted(migrations_dir.glob("*.sql")):
        text = _read(sql_file)
        # Strip line comments so commented-out DDL is ignored.
        text = re.sub(r"--[^\n]*", "", text)
        for match in _CREATE_TABLE_RE.finditer(text):
            name = match.group(1)
            created[name] = Store("table", name, str(sql_file))
        for match in _DROP_TABLE_RE.finditer(text):
            dropped.add(match.group(1))

    for name, store in created.items():
        if name in dropped:
            continue
        stores.append(store)
    return stores


def discover_table_columns(migrations_dir: Path) -> dict[str, set[str]]:
    """Discover column names per table from SQL migrations.

    Returns a mapping of table name -> set of column names. Only columns
    declared inside a CREATE TABLE (...) body are collected.
    """
    columns: dict[str, set[str]] = {}
    if not migrations_dir.is_dir():
        print(f"error: migrations directory not found: {migrations_dir}", file=sys.stderr)
        raise SystemExit(2)

    for sql_file in sorted(migrations_dir.glob("*.sql")):
        text = _read(sql_file)
        text = re.sub(r"--[^\n]*", "", text)
        for match in _CREATE_TABLE_RE.finditer(text):
            table = match.group(1)
            body = _extract_create_table_body(text, match.end())
            if body is None:
                continue
            cols = columns.setdefault(table, set())
            for col_match in _COLUMN_RE.finditer(body):
                col = col_match.group(1)
                if col.lower() in _SQL_NON_COLUMN_KEYWORDS:
                    continue
                cols.add(col)
    return columns


def _extract_create_table_body(text: str, start: int) -> str | None:
    """Return the parenthesised body of a CREATE TABLE statement."""
    idx = text.find("(", start)
    if idx == -1:
        return None
    depth = 0
    for pos in range(idx, len(text)):
        ch = text[pos]
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return text[idx + 1 : pos]
    return None
>>>>>>> SEARCH
=======
    for name, store in created.items():
        if name in dropped:
            continue
        stores.append(store)
    return stores


def discover_table_columns(migrations_dir: Path) -> dict[str, set[str]]:
    """Discover column names per table from SQL migrations.

    Returns a mapping of table name -> set of column names. Only columns
    declared inside a CREATE TABLE (...) body are collected.
    """
    columns: dict[str, set[str]] = {}
    if not migrations_dir.is_dir():
        print(f"error: migrations directory not found: {migrations_dir}", file=sys.stderr)
        raise SystemExit(2)

    for sql_file in sorted(migrations_dir.glob("*.sql")):
        text = _read(sql_file)
        text = re.sub(r"--[^\n]*", "", text)
        for match in _CREATE_TABLE_RE.finditer(text):
            table = match.group(1)
            body = _extract_create_table_body(text, match.end())
            if body is None:
                continue
            cols = columns.setdefault(table, set())
            for col_match in _COLUMN_RE.finditer(body):
                col = col_match.group(1)
                if col.lower() in _SQL_NON_COLUMN_KEYWORDS:
                    continue
                cols.add(col)
    return columns


def _extract_create_table_body(text: str, start: int) -> str | None:
    """Return the parenthesised body of a CREATE TABLE statement."""
    idx = text.find("(", start)
    if idx == -1:
        return None
    depth = 0
    for pos in range(idx, len(text)):
        ch = text[pos]
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return text[idx + 1 : pos]
    return None


def discover_openapi_schemas(openapi_file: Path) -> list[Store]:
    """Discover API schemas registered in openapi.rs."""
    if not openapi_file.is_file():
        print(f"error: openapi file not found: {openapi_file}", file=sys.stderr)
        raise SystemExit(2)

    text = _read(openapi_file)
    names: set[str] = set()

    for block in _COMPONENTS_SCHEMAS_RE.finditer(text):
        for raw in block.group(1).split(","):
            name = raw.strip()
            if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
                names.add(name)

    for match in _OPENAPI_SCHEMA_RE.finditer(text):
        names.add(match.group(1))

    return [Store("schema", name, str(openapi_file)) for name in sorted(names)]


def discover_payloads(worker_dirs: Iterable[Path]) -> list[Store]:
    """Discover payload structs in worker crates."""
    stores: list[Store] = []
    for worker_dir in worker_dirs:
        if not worker_dir.is_dir():
            print(f"error: worker directory not found: {worker_dir}", file=sys.stderr)
            raise SystemExit(2)
        for rs_file in sorted(worker_dir.rglob("*.rs")):
            text = _read(rs_file)
            # Strip line comments to avoid matching commented-out structs.
            text = re.sub(r"//[^\n]*", "", text)
            for match in _STRUCT_RE.finditer(text):
                name = match.group(1)
                stores.append(Store("payload", name, str(rs_file)))
    return stores


# ---------------------------------------------------------------------------
# Inventory parsing
# ---------------------------------------------------------------------------


def parse_inventory(inventory_file: Path) -> set[str]:
    """Extract documented store names from the inventory markdown."""
    if not inventory_file.is_file():
        print(f"error: inventory file not found: {inventory_file}", file=sys.stderr)
        raise SystemExit(2)

    text = _read(inventory_file)
    names: set[str] = set()

    for line in text.splitlines():
        for regex in (_MD_TABLE_ROW_RE, _MD_HEADING_RE, _MD_BULLET_RE):
            match = regex.match(line)
            if match:
                names.add(match.group(1))
                break

    return names


def parse_policies(inventory_file: Path) -> dict[str, StorePolicy]:
    """Parse per-store classification, controls, and field declarations.

    The inventory is expected to declare, for each store, a classification
    (personal, operational, or public), the policy controls (api, exports,
    logs, analytics, retention, deletion), and any field-level classifications.
    """
    if not inventory_file.is_file():
        print(f"error: inventory file not found: {inventory_file}", file=sys.stderr)
        raise SystemExit(2)

    text = _read(inventory_file)
    policies: dict[str, StorePolicy] = {}
    current: StorePolicy | None = None

    for raw_line in text.splitlines():
        line = raw_line.rstrip()
        if not line.strip():
            continue

        # A markdown heading starts a new store section.
        heading = _MD_HEADING_RE.match(line)
        if heading:
            name = heading.group(1)
            current = policies.setdefault(name, StorePolicy(name=name))
            continue

        # A bullet naming a store at top level starts a new store section.
        bullet = _MD_BULLET_RE.match(line)
        if bullet and current is None:
            name = bullet.group(1)
            current = policies.setdefault(name, StorePolicy(name=name))
            continue

        if current is None:
            continue

        classification = _CLASSIFICATION_RE.match(line)
        if classification:
            current.classification = classification.group(1).lower()
            continue

        control = _CONTROL_RE.match(line)
        if control:
            current.controls[control.group(1).lower()] = control.group(2).strip().lower()
            continue

        field_match = _FIELD_RE.match(line)
        if field_match:
            field_name = field_match.group(1)
            field_class = (field_match.group(2) or field_match.group(3) or "").lower()
            field_controls: dict[str, str] = {}
            remainder = field_match.group(4) or ""
            for part in remainder.split(","):
                if ":" in part:
                    key, value = part.split(":", 1)
                    key = key.strip().lower()
                    if key in POLICY_CONTROLS:
                        field_controls[key] = value.strip().lower()
            current.fields.append(
                FieldEntry(
                    store=current.name,
                    name=field_name,
                    classification=field_class,
                    controls=field_controls,
                )
            )

    return policies


def _expected_classification(field_name: str) -> str | None:
    """Return the classification implied by a field name, if any."""
    lowered = field_name.lower()
    for hint in _PERSONAL_FIELD_HINTS:
        if hint in lowered:
            return "personal"
    for hint in _OPERATIONAL_FIELD_HINTS:
        if hint in lowered:
            return "operational"
    for hint in _PUBLIC_FIELD_HINTS:
        if hint in lowered:
            return "public"
    return None


def _control_value_matches(value: str, allowed: set[str]) -> bool:
    """Return True if a control value matches any allowed token."""
    tokens = re.split(r"[\s,;/]+", value.lower())
    return any(token in allowed for token in tokens if token)


def validate_policies(
    policies: dict[str, StorePolicy],
    table_columns: dict[str, set[str]],
) -> list[str]:
    """Validate classification and policy controls for documented stores.

    Returns a list of human-readable violation messages.
    """
    violations: list[str] = []

    for store_name, policy in sorted(policies.items()):
        if policy.classification is None:
            violations.append(
                f"[{store_name}] missing classification (expected one of: {', '.join(CLASSIFICATIONS)})"
            )
        elif policy.classification not in CLASSIFICATIONS:
            violations.append(
                f"[{store_name}] invalid classification '{policy.classification}' "
                f"(expected one of: {', '.join(CLASSIFICATIONS)})"
            )

        for control in POLICY_CONTROLS:
            if control not in policy.controls:
                violations.append(f"[{store_name}] missing policy control '{control}'")

        if policy.classification == "personal":
            for control in _PERSONAL_DENY_CONTROLS:
                value = policy.controls.get(control)
                if value is not None and not _control_value_matches(value, _DENY_VALUES):
                    violations.append(
                        f"[{store_name}] personal data must not be exposed via '{control}' "
                        f"(found '{value}', expected deny/redact)"
                    )
            retention = policy.controls.get("retention")
            if retention is not None and not _control_value_matches(retention, _RETENTION_VALUES):
                violations.append(
                    f"[{store_name}] personal data requires an explicit retention policy "
                    f"(found '{retention}')"
                )
            deletion = policy.controls.get("deletion")
            if deletion is not None and not _control_value_matches(deletion, _DELETION_VALUES):
                violations.append(
                    f"[{store_name}] personal data requires an explicit deletion path "
                    f"(found '{deletion}')"
                )

        # Field-level validation.
        declared_fields = {entry.name for entry in policy.fields}
        for entry in policy.fields:
            if entry.classification not in CLASSIFICATIONS:
                violations.append(
                    f"[{store_name}.{entry.name}] invalid or missing classification "
                    f"'{entry.classification}' (expected one of: {', '.join(CLASSIFICATIONS)})"
                )
                continue
            expected = _expected_classification(entry.name)
            if expected is not None and expected != entry.classification:
                violations.append(
                    f"[{store_name}.{entry.name}] misclassified as '{entry.classification}' "
                    f"(expected '{expected}' based on field name)"
                )
            if entry.classification == "personal":
                for control, value in entry.controls.items():
                    if control in _PERSONAL_DENY_CONTROLS and not _control_value_matches(value, _DENY_VALUES):
                        violations.append(
                            f"[{store_name}.{entry.name}] personal field must not be exposed via "
                            f"'{control}' (found '{value}', expected deny/redact)"
                        )

        # Cross-check declared fields against discovered SQL columns.
        columns = table_columns.get(store_name)
        if columns:
            missing = sorted(columns - declared_fields)
            for col in missing:
                violations.append(
                    f"[{store_name}.{col}] column not classified in inventory"
                )
            unknown = sorted(declared_fields - columns)
            for col in unknown:
                violations.append(
                    f"[{store_name}.{col}] classified in inventory but not found in migrations"
                )

    return violations


# ---------------------------------------------------------------------------
# Validation
# ---------------------------------------------------------------------------


def validate(
    stores: Iterable[Store],
    documented_names: set[str],
    policies: dict[str, StorePolicy] | None = None,
    table_columns: dict[str, set[str]] | None = None,
) -> Report:
    report = Report(inventory_entries=set(documented_names))
    for store in stores:
        if store.name in documented_names:
            report.documented.append(store)
        else:
            report.undocumented.append(store)
    if policies is not None:
        report.policy_violations = validate_policies(policies, table_columns or {})
    return report


def _format_store(store: Store) -> str:
    return f"  - [{store.kind}] {store.name}  ({store.source})"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[2],
        help="Repository root (defaults to two levels above this script).",
    )
    parser.add_argument(
        "--inventory",
        type=Path,
        default=None,
        help="Path to docs/data-inventory.md (defaults to <root>/docs/data-inventory.md).",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Also fail if the inventory documents names not found in source.",
    )
    args = parser.parse_args(argv)

    root: Path = args.root
    inventory_file = args.inventory or (root / "docs" / "data-inventory.md")

    migrations_dir = root / "backend" / "migrations"
    openapi_file = root / "backend" / "src" / "openapi.rs"
    worker_dirs = [
        root / "worker" / "stellar_listener",
        root / "worker" / "sync",
        root / "worker" / "indexer",
        root / "worker" / "indexer" / "worker",
    ]

    stores: list[Store] = []
    stores.extend(discover_tables(migrations_dir))
    stores.extend(discover_openapi_schemas(openapi_file))
    stores.extend(discover_payloads(worker_dirs))

    documented_names = parse_inventory(inventory_file)
    policies = parse_policies(inventory_file)
    table_columns = discover_table_columns(migrations_dir)
    report = validate(stores, documented_names, policies, table_columns)

    if report.undocumented:
        print("Undocumented user-linked data stores detected:", file=sys.stderr)
        for store in report.undocumented:
            print(_format_store(store), file=sys.stderr)
        print(
            f"\nAdd these entries to {inventory_file.relative_to(root)} "
            "with owner, purpose, retention, and deletion path.",
            file=sys.stderr,
        )
        return 1

    if report.policy_violations:
        print("Field classification policy violations detected:", file=sys.stderr)
        for violation in report.policy_violations:
            print(f"  - {violation}", file=sys.stderr)
        print(
            f"\nUpdate {inventory_file.relative_to(root)} so every store declares a "
            "classification (personal, operational, public), the api/exports/logs/"
            "analytics/retention/deletion controls, and a classification for each field.",
            file=sys.stderr,
        )
        return 1

    if args.strict:
        discovered_names = {store.name for store in stores}
        stale = sorted(report.inventory_entries - discovered_names)
        if stale:
            print("Inventory documents stores not found in source:", file=sys.stderr)
            for name in stale:
                print(f"  - {name}", file=sys.stderr)
            return 1

    print(
        f"OK: {len(report.documented)} data stores documented in "
        f"{inventory_file.relative_to(root)} with classification policy satisfied."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())