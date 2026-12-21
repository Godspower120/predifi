#!/usr/bin/env bash
# test_all.sh
# ---------------------------------------------------------------------------
# Runs the full test suite for every crate in the PrediFi workspace
# sequentially, then prints a consolidated pass/fail summary.
#
# Usage (run from the `contract/` workspace root):
#   bash scripts/test_all.sh
#
# Exit codes:
#   0 – all crates passed
#   1 – one or more crates failed
# ---------------------------------------------------------------------------

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKSPACE_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

# Crates to test in order (relative to WORKSPACE_ROOT)
CRATES=(
  "contracts/predifi-errors"
  "contracts/access-control"
  "contracts/predifi-contract"
)

# Focused test modules that must always run as part of standard validation.
# Each entry is "<crate relative path>::<test module / filter>".
# These cover the protocol invariants introduced for:
#   #409 stable semantic outcome identifiers
#   #410 claim expiry and unclaimed-funds disposition
#   #414 emergency cancellation compensation & escrow conservation
#   #416 contract capability registry
REQUIRED_TEST_FILTERS=(
  "contracts/predifi-contract::outcome_identity"
  "contracts/predifi-contract::claim_expiry"
  "contracts/predifi-contract::emergency_cancel"
  "contracts/predifi-contract::capability_registry"
  "contracts/predifi-contract::conservation"
)

# ── Undefined-behavior / concurrency analysis configuration ──────────────────
# Pinned toolchain versions so analysis runs are reproducible across machines
# and CI. Override locally by exporting the variable before invoking the script.
MIRI_TOOLCHAIN="${MIRI_TOOLCHAIN:-nightly-2024-06-01}"
SANITIZER_TOOLCHAIN="${SANITIZER_TOOLCHAIN:-nightly-2024-06-01}"
# Bounded runtime (seconds) for each analysis invocation. A timeout is treated
# as a failure so a hung analysis can never silently pass.
ANALYSIS_TIMEOUT_SECS="${ANALYSIS_TIMEOUT_SECS:-900}"

# Crates that are analysed with Miri. Crates not listed here are explicitly
# excluded from Miri coverage (see MIRI_EXCLUSIONS below for the reason).
MIRI_CRATES=(
  "contracts/predifi-errors"
  "contracts/access-control"
)

# Explicit Miri coverage exclusions: "<crate>::<reason>".
# - predifi-contract: uses host/FFI and large wasm-oriented test fixtures that
#   are not supported under Miri's interpreter; covered by the sanitizer job
#   and the standard test suite instead.
MIRI_EXCLUSIONS=(
  "contracts/predifi-contract::unsupported host/FFI + wasm fixtures under Miri"
)

# Crates that are analysed with the address/thread sanitizer build.
SANITIZER_CRATES=(
  "contracts/predifi-errors"
  "contracts/access-control"
)

# Explicit sanitizer coverage exclusions: "<crate>::<reason>".
# - predifi-contract: requires a wasm target that cannot be linked with the
#   host sanitizer runtimes; covered by the standard test suite.
SANITIZER_EXCLUSIONS=(
  "contracts/predifi-contract::wasm target incompatible with host sanitizers"
)

# Test filters that are skipped under Miri (e.g. tests that rely on wall-clock
# time, randomness, or unsupported syscalls). Format: "<crate>::<filter>".
MIRI_TEST_EXCLUSIONS=(
  "contracts/access-control::timing"
)

# Set ANALYSIS_SKIP=1 to skip the analysis jobs (e.g. on stable-only runners).
ANALYSIS_SKIP="${ANALYSIS_SKIP:-0}"

PASS=()
FAIL=()

# run_with_timeout <seconds> <cmd...>
# Runs a command with a hard wall-clock bound. Returns 124 on timeout.
run_with_timeout() {
  local timeout_secs="$1"
  shift
  if command -v timeout >/dev/null 2>&1; then
    timeout --kill-after=30 "${timeout_secs}" "$@"
  else
    # Fallback for environments without coreutils `timeout`.
    "$@" &
    local pid=$!
    local waited=0
    while kill -0 "${pid}" 2>/dev/null; do
      if (( waited >= timeout_secs )); then
        kill -TERM "${pid}" 2>/dev/null || true
        sleep 2
        kill -KILL "${pid}" 2>/dev/null || true
        wait "${pid}" 2>/dev/null || true
        return 124
      fi
      sleep 1
      waited=$((waited + 1))
    done
    wait "${pid}"
  fi
}

# is_excluded <crate> <exclusion-array-name>
is_excluded() {
  local crate="$1"
  local -n exclusions="$2"
  local entry
  for entry in "${exclusions[@]}"; do
    if [[ "${entry%%::*}" == "${crate}" ]]; then
      return 0
    fi
  done
  return 1
}

echo "══════════════════════════════════════════════"
echo "  PrediFi – Test All Crates"
echo "  Workspace: ${WORKSPACE_ROOT}"
echo "══════════════════════════════════════════════"
echo ""

for crate in "${CRATES[@]}"; do
  crate_path="${WORKSPACE_ROOT}/${crate}"
  crate_name="$(basename "${crate}")"

  echo "──────────────────────────────────────────────"
  echo "  Testing: ${crate_name}"
  echo "──────────────────────────────────────────────"

  if cargo test --manifest-path "${crate_path}/Cargo.toml" 2>&1; then
    PASS+=("${crate_name}")
    echo "✅  ${crate_name} PASSED"
  else
    FAIL+=("${crate_name}")
    echo "❌  ${crate_name} FAILED"
  fi

  echo ""
done

# ── Required focused test modules ────────────────────────────────────────────
echo "──────────────────────────────────────────────"
echo "  Required protocol test modules"
echo "──────────────────────────────────────────────"

for entry in "${REQUIRED_TEST_FILTERS[@]}"; do
  crate="${entry%%::*}"
  filter="${entry##*::}"
  crate_path="${WORKSPACE_ROOT}/${crate}"
  crate_name="$(basename "${crate}")"
  label="${crate_name}::${filter}"

  echo "  ▶  ${label}"

  if cargo test --manifest-path "${crate_path}/Cargo.toml" "${filter}" 2>&1; then
    echo "  ✅  ${label} PASSED"
  else
    FAIL+=("${label}")
    echo "  ❌  ${label} FAILED"
  fi

  echo ""
done

# ── Undefined-behavior and concurrency analysis ──────────────────────────────
# Runs Miri (undefined behavior / aliasing) and sanitizer (data race) checks
# with pinned toolchains, bounded runtimes, and explicit coverage exclusions.
#
# Local usage:
#   bash scripts/test_all.sh                       # full suite + analysis
#   ANALYSIS_SKIP=1 bash scripts/test_all.sh       # skip analysis jobs
#   MIRI_TOOLCHAIN=nightly-2024-06-01 \
#     SANITIZER_TOOLCHAIN=nightly-2024-06-01 \
#     ANALYSIS_TIMEOUT_SECS=900 bash scripts/test_all.sh
#
# Reproducible validation commands (run from `contract/`):
#   rustup toolchain install nightly-2024-06-01 --component miri rust-src
#   cargo +nightly-2024-06-01 miri test --manifest-path contracts/predifi-errors/Cargo.toml
#   RUSTFLAGS="-Zsanitizer=thread" \
#     cargo +nightly-2024-06-01 test -Zbuild-std \
#     --target x86_64-unknown-linux-gnu \
#     --manifest-path contracts/access-control/Cargo.toml
echo "──────────────────────────────────────────────"
echo "  Undefined-behavior / concurrency analysis"
echo "──────────────────────────────────────────────"

if [[ "${ANALYSIS_SKIP}" == "1" ]]; then
  echo "  ⏭  Analysis skipped (ANALYSIS_SKIP=1)"
  echo ""
else
  # ── Miri ───────────────────────────────────────────────────────────────────
  echo "  Miri toolchain: ${MIRI_TOOLCHAIN} (timeout ${ANALYSIS_TIMEOUT_SECS}s)"

  for entry in "${MIRI_EXCLUSIONS[@]}"; do
    echo "  ⏭  Miri excluded: ${entry}"
  done

  if ! rustup toolchain list 2>/dev/null | grep -q "^${MIRI_TOOLCHAIN}"; then
    echo "  ❌  Miri toolchain '${MIRI_TOOLCHAIN}' is not installed."
    echo "      Install with: rustup toolchain install ${MIRI_TOOLCHAIN} --component miri rust-src"
    FAIL+=("miri:toolchain-missing")
  else
    for crate in "${MIRI_CRATES[@]}"; do
      crate_path="${WORKSPACE_ROOT}/${crate}"
      crate_name="$(basename "${crate}")"
      label="miri::${crate_name}"

      if is_excluded "${crate}" MIRI_EXCLUSIONS; then
        echo "  ⏭  ${label} excluded"
        continue
      fi

      echo "  ▶  ${label}"
      miri_args=(+${MIRI_TOOLCHAIN} miri test --manifest-path "${crate_path}/Cargo.toml")
      for skip in "${MIRI_TEST_EXCLUSIONS[@]}"; do
        if [[ "${skip%%::*}" == "${crate}" ]]; then
          miri_args+=(-- --skip "${skip##*::}")
        fi
      done

      if run_with_timeout "${ANALYSIS_TIMEOUT_SECS}" cargo "${miri_args[@]}" 2>&1; then
        PASS+=("${label}")
        echo "  ✅  ${label} PASSED"
      else
        rc=$?
        FAIL+=("${label}")
        if [[ ${rc} -eq 124 ]]; then
          echo "  ❌  ${label} TIMED OUT after ${ANALYSIS_TIMEOUT_SECS}s"
        else
          echo "  ❌  ${label} FAILED"
        fi
      fi
      echo ""
    done
  fi

  # ── Sanitizers ─────────────────────────────────────────────────────────────
  echo "  Sanitizer toolchain: ${SANITIZER_TOOLCHAIN} (timeout ${ANALYSIS_TIMEOUT_SECS}s)"

  for entry in "${SANITIZER_EXCLUSIONS[@]}"; do
    echo "  ⏭  Sanitizer excluded: ${entry}"
  done

  if ! rustup toolchain list 2>/dev/null | grep -q "^${SANITIZER_TOOLCHAIN}"; then
    echo "  ❌  Sanitizer toolchain '${SANITIZER_TOOLCHAIN}' is not installed."
    echo "      Install with: rustup toolchain install ${SANITIZER_TOOLCHAIN} --component rust-src"
    FAIL+=("sanitizer:toolchain-missing")
  else
    for crate in "${SANITIZER_CRATES[@]}"; do
      crate_path="${WORKSPACE_ROOT}/${crate}"
      crate_name="$(basename "${crate}")"
      label="sanitizer::${crate_name}"

      if is_excluded "${crate}" SANITIZER_EXCLUSIONS; then
        echo "  ⏭  ${label} excluded"
        continue
      fi

      echo "  ▶  ${label}"
      if RUSTFLAGS="-Zsanitizer=thread" \
        run_with_timeout "${ANALYSIS_TIMEOUT_SECS}" \
        cargo "+${SANITIZER_TOOLCHAIN}" test -Zbuild-std \
        --target x86_64-unknown-linux-gnu \
        --manifest-path "${crate_path}/Cargo.toml" 2>&1; then
        PASS+=("${label}")
        echo "  ✅  ${label} PASSED"
      else
        rc=$?
        FAIL+=("${label}")
        if [[ ${rc} -eq 124 ]]; then
          echo "  ❌  ${label} TIMED OUT after ${ANALYSIS_TIMEOUT_SECS}s"
        else
          echo "  ❌  ${label} FAILED"
        fi
      fi
      echo ""
    done
  fi
fi

# ── Summary ──────────────────────────────────────────────────────────────────
echo "══════════════════════════════════════════════"
echo "  Summary"
echo "══════════════════════════════════════════════"
echo "  Passed : ${#PASS[@]} / $(( ${#PASS[@]} + ${#FAIL[@]} ))"

for name in "${PASS[@]}"; do
  echo "    ✅  ${name}"
done

if [[ ${#FAIL[@]} -gt 0 ]]; then
  echo "  Failed : ${#FAIL[@]}"
  for name in "${FAIL[@]}"; do
    echo "    ❌  ${name}"
  done
  echo ""
  echo "❌  Some tests FAILED. See output above for details."
  echo "══════════════════════════════════════════════"
  exit 1
fi

echo ""
echo "✅  All crates passed."
echo "══════════════════════════════════════════════"
exit 0
