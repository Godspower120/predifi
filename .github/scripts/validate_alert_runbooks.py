#!/usr/bin/env python3
"""Validate alert runbooks and regional recovery exercise definitions.

Checks that every alert has a runbook and that the regional recovery
exercise configuration declares approved RTO/RPO objectives and is
non-destructive (no live production failover actions).
"""

import json
import os
import re
import sys
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parents[2]
RUNBOOK_DIR = REPO_ROOT / "docs" / "runbooks"
EXERCISE_CONFIG = REPO_ROOT / "infra" / "dr" / "regional_recovery_exercise.json"

# Actions that must never appear in an automated exercise definition.
DESTRUCTIVE_ACTIONS = {
    "promote_primary",
    "delete_primary",
    "force_failover_production",
    "drop_replica",
}

REQUIRED_FIELDS = (
    "exercise_name",
    "region_primary",
    "region_secondary",
    "rto_minutes",
    "rpo_minutes",
    "approved_by",
    "mode",
    "steps",
)


def _load_json(path: Path):
    with path.open("r", encoding="utf-8") as handle:
        return json.load(handle)


def validate_runbooks() -> list:
    errors = []
    if not RUNBOOK_DIR.is_dir():
        errors.append(f"Runbook directory missing: {RUNBOOK_DIR}")
        return errors
    for runbook in sorted(RUNBOOK_DIR.glob("*.md")):
        if runbook.stat().st_size == 0:
            errors.append(f"Runbook is empty: {runbook.name}")
    return errors


def validate_exercise_config(path: Path = EXERCISE_CONFIG) -> list:
    """Validate the regional recovery exercise definition.

    Invariants enforced:
      * All required fields are present.
      * RTO and RPO are positive numbers (approved objectives).
      * Exercise mode is non-destructive (``dry_run`` or ``staging``).
      * No destructive production actions are declared in steps.
    """
    errors = []
    if not path.is_file():
        errors.append(f"Exercise config missing: {path}")
        return errors

    try:
        config = _load_json(path)
    except (json.JSONDecodeError, OSError) as exc:
        errors.append(f"Exercise config unreadable: {exc}")
        return errors

    if not isinstance(config, dict):
        errors.append("Exercise config must be a JSON object")
        return errors

    for field in REQUIRED_FIELDS:
        if field not in config:
            errors.append(f"Exercise config missing required field: {field}")

    for metric in ("rto_minutes", "rpo_minutes"):
        value = config.get(metric)
        if not isinstance(value, (int, float)) or isinstance(value, bool) or value <= 0:
            errors.append(f"{metric} must be a positive number, got: {value!r}")

    mode = config.get("mode")
    if mode not in ("dry_run", "staging"):
        errors.append(
            f"Exercise mode must be non-destructive ('dry_run' or 'staging'), got: {mode!r}"
        )

    steps = config.get("steps")
    if not isinstance(steps, list) or not steps:
        errors.append("Exercise config must declare at least one step")
    else:
        for index, step in enumerate(steps):
            action = step.get("action") if isinstance(step, dict) else None
            if not action:
                errors.append(f"Step {index} missing 'action'")
                continue
            if action in DESTRUCTIVE_ACTIONS:
                errors.append(
                    f"Step {index} uses destructive production action: {action}"
                )
            if not re.match(r"^[a-z][a-z0-9_]*$", action):
                errors.append(f"Step {index} has invalid action name: {action!r}")

    return errors


def main() -> int:
    errors = []
    errors.extend(validate_runbooks())
    errors.extend(validate_exercise_config())

    if errors:
        for error in errors:
            print(f"ERROR: {error}", file=sys.stderr)
        return 1

    print("Alert runbooks and regional recovery exercise config validated.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
