"""Offline consistency walkthrough for the synthetic release, not a release gate.

Uses only the standard library. Does not execute WASM, contact a network, resolve
Git refs, or prove storage/client compatibility. Run from any working directory.
"""

import copy
import hashlib
import json
import re
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def validate(example):
    require(example["example_only"] is True, "synthetic example marker required")
    require(example["format_version"] == 1, "unsupported manifest format")
    version = example["version"]
    # This walkthrough uses one fixed prerelease, not a general SemVer parser.
    require(version == "0.1.0-rc.1", "unexpected fixture release version")
    source = example["source"]
    require(source["tag"] == "contracts-v" + version, "tag/version mismatch")
    require(re.fullmatch(r"[0-9a-f]{40}", source["commit"]), "invalid source SHA")
    if "build" in example and example["build"].get("workflow"):
        build_wf = example["build"]["workflow"]
        require(build_wf.get("id") is not None, "missing build workflow id")
        require(build_wf.get("run_id") is not None, "missing build workflow run_id")
        require(example["build"].get("toolchain") is not None, "missing build toolchain")
    if "frontend_build" in example:
        frontend = example["frontend_build"]
        require(frontend.get("source_revision") is not None,
                "missing frontend source revision")
        require(frontend["source_revision"] == source["commit"],
                "frontend source revision mismatch")
        require(re.fullmatch(r"[0-9a-f]{64}", frontend.get("lockfile_sha256") or ""),
                "invalid frontend lockfile hash")
        require(re.fullmatch(r"[0-9a-f]{64}", frontend.get("artifact_sha256") or ""),
                "invalid frontend artifact digest")
        require(frontend.get("toolchain") is not None,
                "missing frontend build toolchain")
        require(frontend.get("reproducible") is True,
                "frontend build not marked reproducible")
        if "repeated_build_sha256" in frontend:
            require(frontend["repeated_build_sha256"] == frontend["artifact_sha256"],
                    "frontend repeated build digest mismatch")
    if "client_release_manifest" in example:
        manifest = example["client_release_manifest"]
        require(manifest.get("manifest_version") == 1,
                "unsupported client release manifest version")
        require(manifest.get("release_version") == version,
                "client manifest release version mismatch")
        require(manifest.get("source_commit") == source["commit"],
                "client manifest source commit mismatch")
        packages = manifest.get("packages")
        require(isinstance(packages, list) and packages,
                "client manifest requires packages")
        package_names = set()
        for package in packages:
            name = package.get("name")
            require(isinstance(name, str) and name, "missing package name")
            require(name not in package_names, "duplicate package name")
            package_names.add(name)
            require(re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?",
                                 package.get("version") or ""),
                    "invalid package version")
            api_range = package.get("supported_api_range") or {}
            require(re.fullmatch(r"\d+\.\d+\.\d+", api_range.get("min") or ""),
                    "invalid supported API range minimum")
            require(re.fullmatch(r"\d+\.\d+\.\d+", api_range.get("max") or ""),
                    "invalid supported API range maximum")
            require(api_range["min"] <= api_range["max"],
                    "inverted supported API range")
            contract_range = package.get("supported_contract_range") or {}
            require(re.fullmatch(r"\d+\.\d+\.\d+", contract_range.get("min") or ""),
                    "invalid supported contract range minimum")
            require(re.fullmatch(r"\d+\.\d+\.\d+", contract_range.get("max") or ""),
                    "invalid supported contract range maximum")
            require(contract_range["min"] <= contract_range["max"],
                    "inverted supported contract range")
            require(re.fullmatch(r"[0-9a-f]{64}", package.get("package_sha256") or ""),
                    "invalid package hash")
        require("predifi-sdk" in package_names, "missing SDK package entry")
        schema_revisions = manifest.get("schema_revisions")
        require(isinstance(schema_revisions, dict) and schema_revisions,
                "client manifest requires schema revisions")
        for artifact_id, revision in schema_revisions.items():
            require(artifact_id in artifacts, "unknown schema revision artifact")
            require(revision == artifacts[artifact_id]["storage_schema_version"],
                    "client manifest schema revision mismatch")
        history = manifest.get("history")
        require(isinstance(history, list) and history,
                "client manifest requires retained history")
        seen_versions = set()
        for entry in history:
            entry_version = entry.get("release_version")
            require(isinstance(entry_version, str) and entry_version,
                    "missing historical release version")
            require(entry_version not in seen_versions,
                    "duplicate historical release version")
            seen_versions.add(entry_version)
            require(re.fullmatch(r"[0-9a-f]{64}", entry.get("manifest_sha256") or ""),
                    "invalid historical manifest hash")
            require(entry.get("retained") is True,
                    "historical manifest not retained")
        require(version in seen_versions,
                "current release missing from retained history")
=======
=======
    artifacts = {item["id"]: item for item in example["artifacts"]}
    require(len(artifacts) == len(example["artifacts"]), "duplicate artifact ID")
    require(set(artifacts) == {"access-control", "predifi-contract"}, "missing artifact")
    for artifact in artifacts.values():
        digest = hashlib.sha256(bytes.fromhex(artifact["fixture_wasm_hex"])).hexdigest()
        require(digest == artifact["sha256"], "artifact digest mismatch")
        require(digest == artifact["uploaded_wasm_hash"], "upload hash mismatch")
        require(artifact["storage_schema_version"] == 1, "unexpected fixture schema")
        require(artifact["readable_storage_schemas"] == [1], "unknown readable schema")

    seen = set()
    covered = set()
    for record in example["deployments"]:
        require(record["record_id"] not in seen, "duplicate deployment record")
        seen.add(record["record_id"])
        require(record["artifact_id"] in artifacts, "unknown deployment artifact")
        artifact = artifacts[record["artifact_id"]]
        covered.add(record["artifact_id"])
        require(record["release_tag"] == source["tag"], "deployment tag mismatch")
        require(record["source_commit"] == source["commit"], "deployment source mismatch")
        require(record["observed_wasm_hash"] == artifact["sha256"], "deployment hash mismatch")
        require(record["storage_schema_version"] == artifact["storage_schema_version"],
                "deployment schema mismatch")
        require(record["status"] == "synthetic-confirmed", "fixture must not claim live status")
        require(record["network_passphrase"] ==
                "PrediFi offline fixture network; NOT a live network", "wrong fixture network")
        require(re.fullmatch(r"C[A-Z2-7]{55}", record["contract_address"]), "address shape")
        require(re.fullmatch(r"[0-9a-f]{64}", record["transaction_hash"]), "transaction shape")
    require(covered == set(artifacts), "artifact has no deployment record")
    for client in example["clients"]:
        require(client["tested_contract_version"] == version, "untested client version")
        require(client["supported_contract_versions"] == [version],
                "unsupported client version")


def main():
    path = Path(__file__).with_name("contract-release.example.json")
    example = json.loads(path.read_text(encoding="utf-8"))
    validate(example)
    print("PASS: synthetic tag/source/artifact/schema/deployment/client mapping")
    cases = [
        ("artifacts", 0, "sha256", "0" * 64, "artifact digest mismatch"),
        ("deployments", 0, "artifact_id", "unknown", "unknown deployment artifact"),
        ("deployments", 0, "storage_schema_version", 2, "deployment schema mismatch"),
        ("deployments", 0, "source_commit", "2" * 40, "deployment source mismatch"),
        ("clients", 0, "supported_contract_versions", ["0.2.0"], "unsupported client version"),
    ]
    if "client_release_manifest" in example:
        manifest_cases = [
            ("manifest_version", 2, "unsupported client release manifest version"),
            ("release_version", "0.2.0", "client manifest release version mismatch"),
            ("source_commit", "2" * 40, "client manifest source commit mismatch"),
            ("packages", [], "client manifest requires packages"),
            ("schema_revisions", {}, "client manifest requires schema revisions"),
            ("history", [], "client manifest requires retained history"),
        ]
        for key, value, expected in manifest_cases:
            changed_manifest = copy.deepcopy(example)
            changed_manifest["client_release_manifest"][key] = value
            try:
                validate(changed_manifest)
            except ValueError as error:
                require(str(error) == expected, f"unexpected rejection: {error}")
                print(f"PASS: rejected {expected}")
            else:
                raise ValueError(f"failed to reject {expected}")

        package_cases = [
            ("version", "not-a-version", "invalid package version"),
            ("package_sha256", "0" * 63, "invalid package hash"),
            ("supported_api_range", {"min": "1.0.0", "max": "0.9.0"},
             "inverted supported API range"),
            ("supported_contract_range", {"min": "1.0.0", "max": "0.9.0"},
             "inverted supported contract range"),
        ]
        for key, value, expected in package_cases:
            changed_package = copy.deepcopy(example)
            changed_package["client_release_manifest"]["packages"][0][key] = value
            try:
                validate(changed_package)
            except ValueError as error:
                require(str(error) == expected, f"unexpected rejection: {error}")
                print(f"PASS: rejected {expected}")
            else:
                raise ValueError(f"failed to reject {expected}")

        duplicate_package = copy.deepcopy(example)
        duplicate_package["client_release_manifest"]["packages"].append(
            copy.deepcopy(duplicate_package["client_release_manifest"]["packages"][0]))
        try:
            validate(duplicate_package)
        except ValueError as error:
            require(str(error) == "duplicate package name", f"unexpected rejection: {error}")
            print("PASS: rejected duplicate package name")
        else:
            raise ValueError("failed to reject duplicate package name")

        schema_cases = [
            ("unknown-artifact", 1, "unknown schema revision artifact"),
            ("access-control", 2, "client manifest schema revision mismatch"),
        ]
        for artifact_id, revision, expected in schema_cases:
            changed_schema = copy.deepcopy(example)
            changed_schema["client_release_manifest"]["schema_revisions"][artifact_id] = revision
            try:
                validate(changed_schema)
            except ValueError as error:
                require(str(error) == expected, f"unexpected rejection: {error}")
                print(f"PASS: rejected {expected}")
            else:
                raise ValueError(f"failed to reject {expected}")

        history_cases = [
            ("manifest_sha256", "0" * 63, "invalid historical manifest hash"),
            ("retained", False, "historical manifest not retained"),
            ("release_version", "", "missing historical release version"),
        ]
        for key, value, expected in history_cases:
            changed_history = copy.deepcopy(example)
            changed_history["client_release_manifest"]["history"][0][key] = value
            try:
                validate(changed_history)
            except ValueError as error:
                require(str(error) == expected, f"unexpected rejection: {error}")
                print(f"PASS: rejected {expected}")
            else:
                raise ValueError(f"failed to reject {expected}")

        duplicate_history = copy.deepcopy(example)
        duplicate_history["client_release_manifest"]["history"].append(
            copy.deepcopy(duplicate_history["client_release_manifest"]["history"][0]))
        try:
            validate(duplicate_history)
        except ValueError as error:
            require(str(error) == "duplicate historical release version",
                    f"unexpected rejection: {error}")
            print("PASS: rejected duplicate historical release version")
        else:
            raise ValueError("failed to reject duplicate historical release version")

        missing_current = copy.deepcopy(example)
        missing_current["client_release_manifest"]["history"] = [
            entry for entry in missing_current["client_release_manifest"]["history"]
            if entry["release_version"] != example["version"]
        ]
        try:
            validate(missing_current)
        except ValueError as error:
            require(str(error) == "current release missing from retained history",
                    f"unexpected rejection: {error}")
            print("PASS: rejected current release missing from retained history")
        else:
            raise ValueError("failed to reject current release missing from retained history")
    for section, index, key, value, expected in cases:
        changed = copy.deepcopy(example)
        changed[section][index][key] = value
        try:
            validate(changed)
        except ValueError as error:
            require(str(error) == expected, f"unexpected rejection: {error}")
            print(f"PASS: rejected {expected}")
        else:
            raise ValueError(f"failed to reject {expected}")
    
    # Negative test case for missing build toolchain
    changed_toolchain = copy.deepcopy(example)
    changed_toolchain["build"]["toolchain"] = None
    try:
        validate(changed_toolchain)
    except ValueError as error:
        require(str(error) == "missing build toolchain", f"unexpected rejection: {error}")
        print("PASS: rejected missing build toolchain")
    else:
        raise ValueError("failed to reject missing build toolchain")

    # Negative test cases for frontend build provenance
    if "frontend_build" in example:
        frontend_cases = [
            ("source_revision", None, "missing frontend source revision"),
            ("source_revision", "2" * 40, "frontend source revision mismatch"),
            ("lockfile_sha256", None, "invalid frontend lockfile hash"),
            ("lockfile_sha256", "not-a-hash", "invalid frontend lockfile hash"),
            ("artifact_sha256", None, "invalid frontend artifact digest"),
            ("artifact_sha256", "0" * 63, "invalid frontend artifact digest"),
            ("toolchain", None, "missing frontend build toolchain"),
            ("reproducible", False, "frontend build not marked reproducible"),
            ("repeated_build_sha256", "0" * 64, "frontend repeated build digest mismatch"),
        ]
        for key, value, expected in frontend_cases:
            changed_frontend = copy.deepcopy(example)
            changed_frontend["frontend_build"][key] = value
            try:
                validate(changed_frontend)
            except ValueError as error:
                require(str(error) == expected, f"unexpected rejection: {error}")
                print(f"PASS: rejected {expected}")
            else:
                raise ValueError(f"failed to reject {expected}")
    print("No WASM executed and no network deployment performed.")


if __name__ == "__main__":
    main()
