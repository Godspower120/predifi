#!/usr/bin/env python3
"""Block migrations that would break rollback to the previous application release.

Policy: docs/migrations/expand-migrate-contract.md

Checks, for migrations newer than POLICY_BASELINE (older files predate the policy):
  1. Every migration declares a phase header:
         -- migration-phase: expand | migrate | contract
         -- compatible-app-versions: <which releases work with this schema>
  2. Statements that break the previous release (drops, renames, type changes,
     new NOT NULL constraints, deletes) are only allowed in a `contract`
     migration.
  3. A `contract` migration names the expand migration it finishes
     (`-- contracts: <file>.sql`). That file must already exist on the base
     branch, so the expand step shipped in an earlier release.
  4. A `contract` migration links an approved recovery plan
     (`-- recovery-plan: docs/migrations/recovery/<file>.md`) that has every
     required section and a non-empty `Approved-by:` line.

With --base, it also checks the pull request's diff:
  5. Already-merged migration files are never edited, renamed, or deleted.
  6. New files use a fresh numeric prefix higher than every existing one.

Exits 1 with a list of problems, 0 otherwise. Standard library only.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

MIGRATIONS_DIR = "backend/migrations"
RECOVERY_DIR = "docs/migrations/recovery"
# Highest migration version that existed before this policy. Files at or below
# it are grandfathered: their history is documented in
# docs/MIGRATION_DEPLOYMENT_GUIDE.md and they must not be edited.
POLICY_BASELINE = 13

PHASES = {"expand", "migrate", "contract"}

# Migrations that touch outcome identity, claim expiry, or emergency-cancellation
# compensation must declare a backfill/rollback story so the data migration is
# reviewable. See docs/migrations/expand-migrate-contract.md.
SENSITIVE_TOPICS = {
    "outcome-identity": (
        r"\boutcome_id\b",
        "outcome identity (stable semantic identifiers for market outcomes)",
    ),
    "claim-expiry": (
        r"\bclaim(?:s|_expiry|_deadline|_expires_at|_window)\b|\bunclaimed\b",
        "claim expiry / unclaimed-funds disposition",
    ),
    "emergency-compensation": (
        r"\bemergency_cancel\w*\b|\bcompensat\w*\b|\brefund\w*\b",
        "emergency-cancellation compensation semantics",
    ),
}
BACKFILL_PATTERN = re.compile(r"\bUPDATE\b[\s\S]*?\bSET\b", re.I)

# Operational budgets for migrations run against representative data volumes.
# See docs/migrations/operational-budgets.md. A migration may override any
# budget with a header line, e.g. `-- budget-max-lock-wait-seconds: 30`.
BUDGETS = {
    "max-lock-wait-seconds": 5.0,
    "max-disk-growth-mb": 512.0,
    "max-rollback-seconds": 300.0,
    "max-replica-lag-seconds": 10.0,
}
BUDGET_HEADER = {
    "max-lock-wait-seconds": "budget-max-lock-wait-seconds",
    "max-disk-growth-mb": "budget-max-disk-growth-mb",
    "max-rollback-seconds": "budget-max-rollback-seconds",
    "max-replica-lag-seconds": "budget-max-replica-lag-seconds",
}
# Representative row counts used by the simulation mode. Override with
# --volume <table>=<rows> (repeatable) or --volume-scale <factor>.
DEFAULT_VOLUME = {
    "markets": 250_000,
    "outcomes": 1_000_000,
    "orders": 5_000_000,
    "trades": 5_000_000,
    "positions": 2_000_000,
}
# Rough per-row cost model (bytes written, seconds of work) used to estimate
# the metrics when no live database is available. These are deliberately
# conservative so the gate fails closed on obviously expensive migrations.
ROW_BYTES = 256
ROWS_PER_SECOND = 50_000
LOCK_SECONDS_PER_ROW = 0.000002
REPLICA_LAG_FACTOR = 0.25
ROLLBACK_FACTOR = 1.5
# Statements that take a table-level lock for the duration of a rewrite.
REWRITE_PATTERN = re.compile(
    r"\bALTER\s+TABLE\b[\s\S]*?\b(?:ALTER\s+(?:COLUMN\s+)?\w+\s+(?:SET\s+DATA\s+)?TYPE|"
    r"ADD\s+COLUMN\b[^;]*\bNOT\s+NULL\b[^;]*\bDEFAULT\b|SET\s+NOT\s+NULL)\b",
    re.I,
)
TABLE_REF = re.compile(r"\b(?:ALTER\s+TABLE|UPDATE|DELETE\s+FROM|INSERT\s+INTO|CREATE\s+(?:UNIQUE\s+)?INDEX\s+\w+\s+ON)\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?\"?(\w+)\"?", re.I)
INDEX_PATTERN = re.compile(r"\bCREATE\s+(?:UNIQUE\s+)?INDEX\b", re.I)
CONCURRENTLY = re.compile(r"\bCONCURRENTLY\b", re.I)


def parse_volume(specs: list[str], scale: float) -> dict[str, int]:
    volume = {table: max(0, int(rows * scale)) for table, rows in DEFAULT_VOLUME.items()}
    for spec in specs:
        if "=" not in spec:
            raise SystemExit(f"--volume expects <table>=<rows>, got {spec!r}")
        table, rows = spec.split("=", 1)
        try:
            volume[table.strip()] = max(0, int(rows))
        except ValueError:
            raise SystemExit(f"--volume rows must be an integer, got {rows!r}") from None
    return volume


def budget_limits(meta: dict[str, str], overrides: dict[str, float]) -> dict[str, float]:
    limits = dict(BUDGETS)
    for key, header in BUDGET_HEADER.items():
        raw = meta.get(header)
        if raw is not None:
            try:
                limits[key] = float(raw)
            except ValueError:
                pass
        if key in overrides:
            limits[key] = overrides[key]
    return limits


def estimate_metrics(sql: str, volume: dict[str, int]) -> dict[str, float]:
    """Estimate lock wait, disk growth, rollback time and replica lag.

    This is a deterministic cost model over the migration's statements and the
    representative row counts; it never touches a database. Replace it with
    measured values from a staging run when those are available.
    """
    clean = strip_sql_noise(sql)
    tables = {m.group(1).lower() for m in TABLE_REF.finditer(clean)}
    rows = sum(volume.get(table, 0) for table in tables) or sum(volume.values())
    rewrites = len(REWRITE_PATTERN.findall(clean))
    indexes = len(INDEX_PATTERN.findall(clean))
    concurrent = len(CONCURRENTLY.findall(clean))
    blocking_indexes = max(0, indexes - concurrent)

    lock_wait = rows * LOCK_SECONDS_PER_ROW * (rewrites + blocking_indexes)
    disk_growth_mb = (rows * ROW_BYTES * (rewrites + indexes)) / (1024 * 1024)
    rollback_seconds = (rows / ROWS_PER_SECOND) * ROLLBACK_FACTOR * max(1, rewrites + indexes)
    replica_lag_seconds = (rows / ROWS_PER_SECOND) * REPLICA_LAG_FACTOR * max(1, rewrites + indexes)
    return {
        "max-lock-wait-seconds": round(lock_wait, 3),
        "max-disk-growth-mb": round(disk_growth_mb, 3),
        "max-rollback-seconds": round(rollback_seconds, 3),
        "max-replica-lag-seconds": round(replica_lag_seconds, 3),
    }


def check_budgets(
    sql: str,
    meta: dict[str, str],
    volume: dict[str, int],
    overrides: dict[str, float],
    where: str,
    errors: list[str],
    report: list[dict[str, object]],
) -> None:
    limits = budget_limits(meta, overrides)
    metrics = estimate_metrics(sql, volume)
    exceeded = [
        f"{key}={metrics[key]} exceeds budget {limits[key]}"
        for key in BUDGETS
        if metrics[key] > limits[key]
    ]
    for problem in exceeded:
        errors.append(f"{where}: {problem} at representative volume; see docs/migrations/operational-budgets.md")
    report.append(
        {
            "migration": where,
            "volume": volume,
            "metrics": metrics,
            "budgets": limits,
            "within_budget": not exceeded,
        }
    )
=======
=======
RECOVERY_SECTIONS = (
    "## Change",
    "## Compatible application versions",
    "## Pre-flight",
    "## Recovery",
    "## Verification",
)

# (pattern, explanation). Patterns run against SQL with comments and string
# literals removed, so a word inside a comment does not trigger them.
INCOMPATIBLE = [
    (r"\bDROP\s+TABLE\b", "DROP TABLE removes data the previous release reads"),
    (r"\bDROP\s+COLUMN\b", "DROP COLUMN breaks queries in the previous release"),
    (r"\bDROP\s+SCHEMA\b", "DROP SCHEMA removes objects the previous release uses"),
    (r"\bDROP\s+(?:VIEW|MATERIALIZED\s+VIEW|FUNCTION|TYPE)\b", "dropping a view/function/type the previous release may use"),
    (r"\bTRUNCATE\b", "TRUNCATE deletes data irreversibly"),
    (r"\bDELETE\s+FROM\b", "DELETE removes data irreversibly"),
    (r"\bRENAME\s+(?:COLUMN\s+)?\w+\s+TO\b|\bRENAME\s+TO\b", "renaming breaks queries in the previous release"),
    (r"\bALTER\s+(?:COLUMN\s+)?\w+\s+(?:SET\s+DATA\s+)?TYPE\b", "changing a column type can break the previous release's reads and writes"),
    (r"\bALTER\s+(?:COLUMN\s+)?\w+\s+SET\s+NOT\s+NULL\b", "SET NOT NULL rejects inserts from a release that does not write the column"),
    (r"\bALTER\s+(?:COLUMN\s+)?\w+\s+DROP\s+DEFAULT\b", "DROP DEFAULT breaks inserts from a release that relies on the default"),
]
# Clause boundaries inside an ALTER TABLE statement, used to find
# "ADD COLUMN ... NOT NULL" without a DEFAULT (the previous release's INSERTs fail).
ALTER_TABLE = re.compile(r"\bALTER\s+TABLE\b", re.I)
CLAUSE_SPLIT = re.compile(r"\b(?=ADD\b|ALTER\b|DROP\b)", re.I)
NOT_A_COLUMN = re.compile(r"^ADD\s+(?:CONSTRAINT|PRIMARY|UNIQUE|FOREIGN|CHECK|EXCLUDE)\b", re.I)

HEADER = re.compile(r"^\s*--\s*([a-z-]+)\s*:\s*(.+?)\s*$", re.I | re.M)
VERSION = re.compile(r"^(\d+)_.+\.sql$")


def strip_sql_noise(sql: str) -> str:
    sql = re.sub(r"/\*.*?\*/", " ", sql, flags=re.S)
    sql = re.sub(r"--[^\n]*", " ", sql)
    sql = re.sub(r"\$(\w*)\$.*?\$\1\$", " ", sql, flags=re.S)  # dollar-quoted bodies
    sql = re.sub(r"'(?:[^']|'')*'", "''", sql)
    return sql


def headers(sql: str) -> dict[str, str]:
    found: dict[str, str] = {}
    for key, value in HEADER.findall(sql):
        found.setdefault(key.lower(), value)
    return found


def version_of(name: str) -> int | None:
    match = VERSION.match(name)
    return int(match.group(1)) if match else None


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def exists_at(ref: str, path: str) -> bool:
    return subprocess.run(
        ["git", "cat-file", "-e", f"{ref}:{path}"], capture_output=True
    ).returncode == 0


def incompatible_statements(sql: str) -> list[str]:
    clean = strip_sql_noise(sql)
    problems = [why for pattern, why in INCOMPATIBLE if re.search(pattern, clean, re.I)]
    for statement in clean.split(";"):
        if not ALTER_TABLE.search(statement):
            continue
        for clause in CLAUSE_SPLIT.split(statement):
            clause = clause.strip()
            if not clause.upper().startswith("ADD") or NOT_A_COLUMN.match(clause):
                continue
            if re.search(r"\bNOT\s+NULL\b", clause, re.I) and not re.search(r"\bDEFAULT\b", clause, re.I):
                problems.append(
                    "ADD COLUMN ... NOT NULL without DEFAULT rejects inserts from the previous release"
                )
    return problems


def sensitive_topics(sql: str) -> list[tuple[str, str]]:
    clean = strip_sql_noise(sql)
    found: list[tuple[str, str]] = []
    for key, (pattern, description) in SENSITIVE_TOPICS.items():
        if re.search(pattern, clean, re.I):
            found.append((key, description))
    return found


def check_sensitive_migration(sql: str, meta: dict[str, str], where: str, errors: list[str]) -> None:
    topics = sensitive_topics(sql)
    if not topics:
        return
    declared = {t.strip().lower() for t in meta.get("touches", "").split(",") if t.strip()}
    for key, description in topics:
        if key not in declared:
            errors.append(
                f"{where}: touches {description}; add '-- touches: {key}' and document the "
                "backfill and rollback plan in the migration header"
            )
    if BACKFILL_PATTERN.search(strip_sql_noise(sql)) and not meta.get("backfill"):
        errors.append(
            f"{where}: contains a data backfill (UPDATE ... SET); add "
            "'-- backfill: <how rows are populated and how it is resumable/reversible>'"
        )


def check_recovery_plan(root: Path, rel: str, where: str, errors: list[str]) -> None:
    if not rel.startswith(RECOVERY_DIR + "/") or not rel.endswith(".md"):
        errors.append(f"{where}: recovery-plan must be a file under {RECOVERY_DIR}/")
        return
    path = root / rel
    if not path.is_file():
        errors.append(f"{where}: recovery plan {rel} does not exist")
        return
    text = path.read_text(encoding="utf-8")
    missing = [section for section in RECOVERY_SECTIONS if section not in text]
    if missing:
        errors.append(f"{rel}: missing sections {missing}")
    approved = re.search(r"^Approved-by:\s*(\S.*)$", text, re.M)
    if not approved or "<" in approved.group(1):
        errors.append(
            f"{rel}: needs an 'Approved-by: @handle (date)' line filled in by a reviewer "
            "from the owning team before this migration can merge"
        )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--base", help="git ref of the target branch (enables diff checks 3, 5, 6)")
    parser.add_argument(
        "--volume",
        action="append",
        default=[],
        metavar="TABLE=ROWS",
        help="representative row count for a table (repeatable)",
    )
    parser.add_argument(
        "--volume-scale",
        type=float,
        default=1.0,
        help="multiply the default representative row counts by this factor",
    )
    parser.add_argument(
        "--report",
        metavar="PATH",
        help="write a machine-readable JSON budget report to PATH",
    )
    parser.add_argument(
        "--skip-budgets",
        action="store_true",
        help="skip the operational budget simulation (not recommended for CI)",
    )
    for key in BUDGETS:
        parser.add_argument(
            f"--{key}",
            type=float,
            default=None,
            help=f"override the {key} budget for this run",
        )
    args = parser.parse_args()
    volume = parse_volume(args.volume, args.volume_scale)
    overrides = {key: getattr(args, key.replace("-", "_")) for key in BUDGETS if getattr(args, key.replace("-", "_")) is not None}
    report: list[dict[str, object]] = []
    root = Path(args.root)
    directory = root / MIGRATIONS_DIR
    errors: list[str] = []

    files = sorted(p.name for p in directory.glob("*.sql"))
    for name in files:
        if version_of(name) is None:
            errors.append(f"{MIGRATIONS_DIR}/{name}: name must be <NNN>_<description>.sql")

    if args.base:
        diff = git("diff", "--name-status", "-M", f"{args.base}...HEAD", "--", MIGRATIONS_DIR)
        base_files = {
            Path(p).name
            for p in git("ls-tree", "-r", "--name-only", args.base, "--", MIGRATIONS_DIR).split()
            if p.endswith(".sql")
        }
        added: list[str] = []
        for line in diff.splitlines():
            parts = line.split("\t")
            status, paths = parts[0], parts[1:]
            if not paths[-1].endswith(".sql") and not paths[0].endswith(".sql"):
                continue
            if status == "A":
                added.append(Path(paths[0]).name)
            else:
                errors.append(
                    f"{paths[0]}: merged migrations are immutable (status {status}). "
                    "sqlx checksums applied files; add a new migration instead."
                )
        highest_base = max((version_of(n) or 0 for n in base_files), default=0)
        used = {version_of(n) for n in base_files}
        for name in added:
            version = version_of(name)
            if version is None:
                continue
            if version in used:
                errors.append(f"{MIGRATIONS_DIR}/{name}: prefix {version:03d} is already used")
            elif version <= highest_base:
                errors.append(
                    f"{MIGRATIONS_DIR}/{name}: prefix must be higher than the latest merged "
                    f"migration ({highest_base:03d})"
                )
            used.add(version)

    for name in files:
        version = version_of(name)
        if version is None or version <= POLICY_BASELINE:
            continue
        where = f"{MIGRATIONS_DIR}/{name}"
        sql = (directory / name).read_text(encoding="utf-8")
        meta = headers(sql)

        phase = meta.get("migration-phase", "").lower()
        if phase not in PHASES:
            errors.append(f"{where}: add '-- migration-phase: expand|migrate|contract'")
        if not meta.get("compatible-app-versions"):
            errors.append(
                f"{where}: add '-- compatible-app-versions: ...' naming the releases that work "
                "with the schema after this migration (e.g. 'previous and current')"
            )

        check_sensitive_migration(sql, meta, where, errors)

        problems = incompatible_statements(sql)
        if problems and phase != "contract":
            for why in sorted(set(problems)):
                errors.append(f"{where}: {why}; only allowed in a 'contract' migration")

        if not args.skip_budgets:
            check_budgets(sql, meta, volume, overrides, where, errors, report)

        if phase == "contract":
            target = meta.get("contracts", "")
            if not target:
                errors.append(f"{where}: add '-- contracts: <expand migration>.sql'")
            elif not (directory / target).is_file():
                errors.append(f"{where}: contracts target {target} does not exist")
            elif args.base and not exists_at(args.base, f"{MIGRATIONS_DIR}/{target}"):
                errors.append(
                    f"{where}: {target} is not on the base branch yet. Ship the expand "
                    "migration in an earlier release before contracting it."
                )
            plan = meta.get("recovery-plan", "")
            if not plan:
                errors.append(f"{where}: add '-- recovery-plan: {RECOVERY_DIR}/<file>.md'")
            else:
                check_recovery_plan(root, plan, where, errors)

    if args.report:
        import json

        Path(args.report).write_text(
            json.dumps({"volume": volume, "migrations": report}, indent=2) + "\n",
            encoding="utf-8",
        )

    if errors:
        print(f"Migration safety check failed ({len(errors)} problem(s)):", file=sys.stderr)
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        print("See docs/migrations/expand-migrate-contract.md", file=sys.stderr)
        return 1
    print(f"OK: {len(files)} migration file(s) follow the expand-migrate-contract policy.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
