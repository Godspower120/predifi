#!/usr/bin/env bash

set -euo pipefail

MATRIX_FILE="${1:-docs/INTEGRATION_COMPATIBILITY_MATRIX.md}"
if [[ ! -f "${MATRIX_FILE}" ]]; then
    echo "Error: compatibility matrix not found: ${MATRIX_FILE}" >&2
    exit 1
fi

REPOSITORY_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST_DIR="${2:-${REPOSITORY_ROOT}/release-manifests}"
python3 - "${MATRIX_FILE}" "${REPOSITORY_ROOT}" "${MANIFEST_DIR}" <<'PY'
from pathlib import Path
import json
import re
import sys
from urllib.parse import urldefrag

matrix = Path(sys.argv[1]).resolve()
repository = Path(sys.argv[2]).resolve()
manifest_dir = Path(sys.argv[3]).resolve()
lines = matrix.read_text(encoding="utf-8").splitlines()
headers = []
errors = []
checked = 0
found_evidence_table = False
found_capability_registry = False
registry_version = None
registry_features = set()
registry_limits = set()
registry_api_range = None
registry_schema_revision = None
manifest_checked = 0
manifest_versions = set()
manifest_history = {}
manifest_errors = []

SEMVER = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)$")
RANGE = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)\s*-\s*v?(\d+)\.(\d+)\.(\d+)$")
SHA256 = re.compile(r"^[0-9a-f]{64}$")


def parse_semver(value):
    match = SEMVER.match(str(value).strip())
    if not match:
        return None
    return tuple(int(part) for part in match.groups())


def parse_range(value):
    match = RANGE.match(str(value).strip())
    if not match:
        return None
    low = tuple(int(part) for part in match.groups()[:3])
    high = tuple(int(part) for part in match.groups()[3:])
    if low > high:
        return None
    return low, high


def in_range(version, bounds):
    low, high = bounds
    return low <= version <= high


def load_manifests(directory):
    """Load every versioned client release manifest under ``directory``.

    Manifests live at ``<directory>/<version>.json`` (or nested by version) and
    must declare the package version, supported API/contract range, schema
    revision, and artifact hashes. Historical manifests are retained so a
    released version can always be reproduced.
    """
    if not directory.is_dir():
        manifest_errors.append(f"release manifest directory not found: {directory}")
        return {}

    manifests = {}
    for path in sorted(directory.rglob("*.json")):
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            manifest_errors.append(f"{path}: unable to parse manifest ({exc})")
            continue
        if not isinstance(data, dict):
            manifest_errors.append(f"{path}: manifest must be a JSON object")
            continue

        version = parse_semver(data.get("version", ""))
        if version is None:
            manifest_errors.append(f"{path}: manifest must declare a semver 'version'")
            continue

        api_range = parse_range(data.get("supportedApiRange", ""))
        if api_range is None:
            manifest_errors.append(
                f"{path}: manifest must declare a 'supportedApiRange' of the form 'x.y.z - a.b.c'"
            )
            continue

        schema_revision = data.get("schemaRevision")
        if not isinstance(schema_revision, int) or isinstance(schema_revision, bool) or schema_revision < 0:
            manifest_errors.append(f"{path}: manifest must declare an integer 'schemaRevision'")
            continue

        hashes = data.get("hashes")
        if not isinstance(hashes, dict) or not hashes:
            manifest_errors.append(f"{path}: manifest must declare a non-empty 'hashes' object")
            continue
        for name, digest in hashes.items():
            if not isinstance(digest, str) or not SHA256.match(digest.strip().lower()):
                manifest_errors.append(f"{path}: hash for '{name}' must be a sha256 hex digest")
                continue

        if version in manifests:
            manifest_errors.append(f"{path}: duplicate manifest for version {data.get('version')}")
            continue

        manifests[version] = {
            "path": path,
            "version": data.get("version"),
            "apiRange": api_range,
            "schemaRevision": schema_revision,
            "hashes": hashes,
        }
    return manifests

def cells(line):
    return [cell.strip() for cell in line.strip().strip("|").split("|")]

def is_separator(row):
    return all(re.fullmatch(r":?-{3,}:?", cell.replace(" ", "")) for cell in row)

for line_number, line in enumerate(lines, start=1):
    if not line.startswith("|"):
        headers = []
        continue

    row = cells(line)
    if any("validation evidence" in cell.lower() for cell in row):
        found_evidence_table = True
        headers = row
        evidence_index = next(
            index for index, cell in enumerate(headers)
            if "validation evidence" in cell.lower()
        )
        status_index = next(
            (index for index, cell in enumerate(headers) if cell.lower() == "status"),
            None,
        )
        continue
    if not headers or is_separator(row):
        continue

    if len(row) <= evidence_index:
        errors.append(f"line {line_number}: row is missing its evidence column")
        continue

    status = row[status_index].lower() if status_index is not None and len(row) > status_index else ""
    if "planned" in status:
        continue

    checked += 1
    evidence = row[evidence_index]
    links = re.findall(r"\[[^\]]+\]\(([^)]+)\)", evidence)
    valid_reference = False
    for link in links:
        target, _ = urldefrag(link)
        if re.fullmatch(r"https://github\.com/[^/]+/[^/]+/releases/tag/[^/]+", target):
            valid_reference = True
            break
        if target.startswith(("https://", "http://")):
            continue

        evidence_path = (matrix.parent / target).resolve()
        try:
            evidence_path.relative_to(repository)
        except ValueError:
            continue
        if evidence_path.is_file() and (
            ".github/workflows" in evidence_path.as_posix()
            or "test" in evidence_path.name.lower()
            or "tests" in evidence_path.parts
        ):
            valid_reference = True
            break

    if not valid_reference:
        errors.append(
            f"line {line_number}: supported/deprecated entry must link to an existing test, "
            "workflow, or GitHub release"
        )

# Capability registry section: must declare a version, limits, and feature flags
# derived from the release artifact so integrations can pin against them.
registry_heading = re.compile(r"^#{1,6}\s+.*capability\s+registry", re.IGNORECASE)
version_pattern = re.compile(r"capability\s+registry\s+version\s*[:=]\s*`?v?(\d+\.\d+\.\d+)`?", re.IGNORECASE)
feature_pattern = re.compile(r"^\s*[-*]\s*`?([a-z][a-z0-9_]*\.[a-z0-9_.]+)`?\s*[:=-]", re.IGNORECASE)
limit_pattern = re.compile(r"^\s*[-*]\s*`?([a-z][a-z0-9_]*\.[a-z0-9_.]+)`?\s*[:=-]\s*`?\d+", re.IGNORECASE)
api_range_pattern = re.compile(
    r"supported\s+api\s+range\s*[:=]\s*`?v?(\d+\.\d+\.\d+)\s*-\s*v?(\d+\.\d+\.\d+)`?",
    re.IGNORECASE,
)
schema_revision_pattern = re.compile(
    r"schema\s+revision\s*[:=]\s*`?(\d+)`?",
    re.IGNORECASE,
)

in_registry_section = False
for line in lines:
    if registry_heading.match(line):
        found_capability_registry = True
        in_registry_section = True
        continue
    if in_registry_section and re.match(r"^#{1,6}\s+", line):
        in_registry_section = False
    if not in_registry_section:
        continue

    version_match = version_pattern.search(line)
    if version_match:
        registry_version = version_match.group(1)
        continue

    api_range_match = api_range_pattern.search(line)
    if api_range_match:
        registry_api_range = parse_range(
            f"{api_range_match.group(1)} - {api_range_match.group(2)}"
        )
        continue

    schema_revision_match = schema_revision_pattern.search(line)
    if schema_revision_match:
        registry_schema_revision = int(schema_revision_match.group(1))
        continue

    feature_match = feature_pattern.match(line)
    if feature_match:
        registry_features.add(feature_match.group(1).lower())
        continue

    limit_match = limit_pattern.match(line)
    if limit_match:
        registry_limits.add(limit_match.group(1).lower())

if not found_capability_registry:
    errors.append("no Capability Registry section was found")
else:
    if registry_version is None:
        errors.append("capability registry section must declare a semver 'Capability Registry Version'")
    if not registry_features:
        errors.append("capability registry section must list at least one feature flag")
    if not registry_limits:
        errors.append("capability registry section must list at least one limit")

if not found_evidence_table:
    errors.append("no compatibility table with a Validation Evidence column was found")
elif checked == 0:
    errors.append("no supported or deprecated compatibility entries were checked")

if found_capability_registry:
    if registry_api_range is None:
        errors.append(
            "capability registry section must declare a 'Supported API Range' of the form 'x.y.z - a.b.c'"
        )
    if registry_schema_revision is None:
        errors.append("capability registry section must declare a 'Schema Revision'")

# Cross-check versioned client release manifests against the declared ranges.
manifests = load_manifests(manifest_dir)
errors.extend(manifest_errors)

if not manifests and not manifest_errors:
    errors.append(f"no client release manifests were found in {manifest_dir}")

for version, manifest in sorted(manifests.items()):
    manifest_checked += 1
    manifest_versions.add(version)
    manifest_history.setdefault(manifest["schemaRevision"], []).append(version)

    if registry_api_range is not None and not in_range(version, registry_api_range):
        errors.append(
            f"{manifest['path']}: version {manifest['version']} is outside the supported API range "
            f"{registry_api_range[0][0]}.{registry_api_range[0][1]}.{registry_api_range[0][2]} - "
            f"{registry_api_range[1][0]}.{registry_api_range[1][1]}.{registry_api_range[1][2]}"
        )

    if registry_schema_revision is not None and manifest["schemaRevision"] > registry_schema_revision:
        errors.append(
            f"{manifest['path']}: schema revision {manifest['schemaRevision']} exceeds the "
            f"declared schema revision {registry_schema_revision}"
        )

    # Historical manifests must be retained: every released version needs a
    # manifest so older clients remain reproducible.
    expected_name = f"{manifest['version']}.json"
    if manifest["path"].name != expected_name:
        errors.append(
            f"{manifest['path']}: manifest filename must match its version ({expected_name})"
        )

if manifest_checked and registry_api_range is not None:
    latest = max(manifests)
    if not in_range(latest, registry_api_range):
        errors.append(
            f"latest manifest version {manifests[latest]['version']} is not covered by the "
            "supported API range"
        )

if errors:
    print("Compatibility matrix validation failed:")
    for error in errors:
        print(f"- {error}")
    sys.exit(1)

print(
    "Compatibility matrix validation passed "
    f"({checked} supported/deprecated entries, "
    f"capability registry v{registry_version}, "
    f"{len(registry_features)} feature flags, {len(registry_limits)} limits, "
    f"{manifest_checked} release manifests across "
    f"{len(manifest_history)} schema revisions)."
)
PY
