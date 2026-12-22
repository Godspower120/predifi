# Contract Runbooks

The backend reads Soroban contract state through `PREDIFI_STELLAR_RPC_URL` and
records those calls under `query_type` values containing `contract`. The
contract itself is authoritative ([ADR 0001](../adr/0001-contract-state-authoritative.md)).

For the schema and contract change workflow (including how contract interface
changes are proposed, reviewed, and rolled out) and for release sign-off
requirements, see the maintainer handbook:
[`docs/maintainer-handbook.md`](../maintainer-handbook.md). Any contract
interface change must follow that workflow before it reaches production.

Liquidity-provider accounting (shares, deposits, withdrawals, fee accrual,
rounding, loss allocation, and lifecycle edge cases) is specified in
[RFC 0001: Liquidity-Provider Accounting](../rfcs/0001-liquidity-provider-accounting.md).
That RFC is the normative reference for LP behaviour; implementation approval
requires contract maintainer review and passing conservation property tests as
described there.

Protocol design documents (approved designs for the issues below; each is the
normative reference for its area and includes reproducible validation commands):

- [409 — Stable semantic outcome identifiers](409-outcome-identifiers.md)
  (`OutcomeId` newtype, canonical encoding, uniqueness, event payloads, backfill
  migration).
- [410 — Claim expiry and unclaimed-funds disposition](410-claim-expiry.md)
  (claim deadline, outage extensions, residual-fund sink, conservation proof).
- [414 — Emergency cancellation compensation](414-emergency-cancel-compensation.md)
  (compensation matrix and atomic escrow conservation proof).
- [416 — Contract capability registry](416-capability-registry.md)
  (versioned registry schema, artifact-hash mismatch rejection, compatibility
  policy).
- [470 — Capability-aware wallet adapter interfaces](470-wallet-adapter-interfaces.md)
  (standardized identity, network, signing, simulation, and unsupported
  operations; conformance tests for safety checks).
- [471 — Versioned client release manifest](471-client-release-manifest.md)
  (package versions, supported API/contract ranges, schema revisions, and
  hashes; historical manifests retained for reproducibility).
- [476 — Long-duration indexer replay soak test](476-indexer-replay-soak.md)
  (multi-day replay under concurrent reads and restarts; checkpoint
  monotonicity, no loss, stable memory, recovery).
- [478 — Rust undefined-behavior and concurrency analysis jobs](478-rust-ub-concurrency-analysis.md)
  (pinned Miri/sanitizer jobs with bounded runtime and explicit coverage
  exclusions).
- [475 — Worst-case Soroban ceiling benchmarks](475-soroban-ceilings.md)
  (maximum outcomes, participants, TTL extensions, oracle state, and
  settlement measured together; documented ceilings with margin below protocol
  limits).

Creator bonds, per-market protocol revenue accounting, and end-to-end request
deadlines are specified in
[RFC 0002: Creator Bonds, Revenue Attribution, and Request Deadlines](../rfcs/0002-creator-bonds-revenue-and-deadlines.md).
That RFC is the normative reference for bond lifecycle, revenue reconciliation,
and deadline semantics; implementation approval requires contract maintainer
review and passing the invariant tests described there.

---

## Protocol Change Gates

The following protocol changes are gated on an approved design and on
reproducible validation evidence attached to the pull request. None of them
authorise a change to deployed authority or a live-network deployment as part
of routine validation.

### #403 — Threshold multisignature control for protocol administration

**Status:** design-gated. Single-key control of high-impact administrative
actions (upgrade, pause/unpause, parameter changes, treasury and fee
configuration) is replaced by a reviewed threshold model only after the design
below is approved.

**Affected boundaries:** contract admin authority and its storage keys, the
contract interface for admin entry points, the backend's admin/operator tooling,
and the deployment scripts that set the admin address.

**Design requirements (must be captured before implementation):**

- **Enrollment:** how signers are added, the initial threshold, the minimum
  signer count, and the quorum rule (e.g. `m` of `n`). Enrollment must be an
  explicit, auditable contract call, not an implicit side effect of deployment.
- **Rotation:** how a signer is removed or replaced, how the threshold is
  changed, and the invariant that rotation cannot transiently drop the effective
  quorum below the approved minimum.
- **Emergency recovery:** the documented path when signers are lost or
  compromised, including who may invoke it, what it can do, and how it is
  logged and reviewed after the fact.
- **Compatibility gate:** the versioned rollout plan — how the contract
  interface change is proposed, reviewed, and deployed alongside the backend,
  and how the previous single-key authority is retired without a window in
  which neither model is authoritative.

**Validation evidence required in the PR:**

- Unit and integration tests covering enrollment, rotation, threshold changes,
  and emergency recovery, including the negative cases (below-threshold
  approvals rejected, duplicate signers rejected, rotation that would violate
  the minimum quorum rejected).
- A reproducible local run (e.g. `cargo test` for the contract crate plus the
  backend contract test suite) with the exact commands and their output
  recorded in the PR description.
- Confirmation that no production keys, secrets, or live-network transactions
  are included.

### #488 — Threat model: threshold administration and recovery

**Status:** design-gated. The threat model below maps signer compromise,
collusion, lost-key recovery, malicious upgrades, and emergency actions to
controls, owners, and residual risks. Implementation of the threshold model
remains gated on the #403 design and on the evidence listed here.

**Affected boundaries:** contract admin authority and its storage keys, the
contract interface for admin entry points, the backend's admin/operator
tooling, deployment scripts that set the admin address, and the operator
runbook procedures in this document.

**Threat model:**

| Threat | Primary control | Owner | Residual risk |
| --- | --- | --- | --- |
| Single signer key compromised | `m`-of-`n` threshold on every admin entry point; no single key can upgrade, pause, or change parameters | contract-oncall | Compromise of `m` keys simultaneously; mitigated by signer count and rotation cadence |
| Signer collusion (below threshold) | Quorum rule enforced on-chain; duplicate signers rejected; approvals are per-action and expire | contract-oncall | Collusion of `m` signers is indistinguishable from legitimate authority; detected by post-hoc review of admin events |
| Signer collusion (at or above threshold) | Out-of-band review of every admin action; upgrade approval requires maintainer sign-off; emergency actions are logged and reviewed after the fact | maintainers | No on-chain defence against a full quorum; residual risk accepted and bounded by the review process |
| Lost or unavailable signer keys | Documented emergency recovery path (below); rotation replaces a lost signer without dropping the effective quorum below the approved minimum | contract-oncall | Recovery itself requires quorum; a quorum-sized loss is an incident, not a routine operation |
| Malicious or unreviewed upgrade | Versioned rollout plan; capability registry hash check ([416](416-capability-registry.md)); backend fails closed on mismatch | maintainers | A quorum-approved malicious upgrade is not preventable on-chain; mitigated by review and by the registry mismatch alarm |
| Emergency action abused | Emergency actions are narrowly scoped, emit events, and are reviewed after the fact; they cannot move user funds outside the documented paths | contract-oncall | Emergency pause can deny service until reviewed; bounded by the review window |

**Operator procedures:**

1. **Enrollment.** Signers are added only through the explicit, auditable
   enrollment entry point; enrollment is never a side effect of deployment.
   Before enrolling, confirm the proposed signer set meets the approved
   minimum signer count and that the initial threshold is recorded in the
   change ticket. After enrollment, verify the on-chain signer set and
   threshold match the ticket.
2. **Rotation.** To remove or replace a signer, or to change the threshold,
   submit the rotation through the threshold admin entry point. The rotation
   must not transiently drop the effective quorum below the approved minimum;
   a rotation that would do so is rejected on-chain and must not be worked
   around. Record the old and new signer sets and threshold in the ticket.
3. **Emergency recovery.** When signers are lost or compromised, follow the
   documented recovery path: invoke the recovery entry point with the
   remaining quorum, rotate out the affected signers, and restore the
   approved threshold. Recovery actions emit events and are reviewed by the
   maintainers after the fact; do not use recovery to perform routine
   parameter changes.
4. **Upgrade approval.** Every upgrade requires maintainer sign-off recorded
   in the change ticket, a matching backend release embedding the new
   `artifact_hash`, and the versioned rollout plan from the
   [maintainer handbook](../maintainer-handbook.md). Do not upgrade a live
   contract without that approval, and never bypass the capability registry
   check.

**Validation evidence required in the PR:**

- Unit and integration tests covering enrollment, rotation, threshold
  changes, and emergency recovery, including the negative cases
  (below-threshold approvals rejected, duplicate signers rejected, rotation
  that would violate the minimum quorum rejected).
- A reproducible local run of the contract and backend test suites with the
  exact commands and output recorded in the PR description.
- Confirmation that no production keys, secrets, or live-network transactions
  are included.

### #404 — Bonded oracle participation and slashing economics

**Status:** design-gated. Oracle participation remains opt-in; no bond is
required until the design is approved and a migration plan is reviewed.

**Affected boundaries:** oracle registration and stake accounting in contract
storage, the resolution path that consumes oracle reports, the backend's oracle
indexing and reporting, and operator documentation for running an oracle.

**Design requirements (must be captured before implementation):**

- **Opt-in bond model:** bond asset, minimum bond size, lock and unbonding
  periods, and how a bonded oracle differs from an unbonded one in the
  resolution path.
- **Objective fault criteria:** the deterministic, on-chain-checkable
  conditions that constitute a slashable fault (e.g. conflicting reports for
  the same market, a report that contradicts settled on-chain state, missed
  reporting deadlines). Subjective judgements must not be slashable.
- **Evidence:** what is recorded on-chain to support a slash, how long it is
  retained, and how a third party can verify it from chain state alone.
- **Appeal rights:** who may appeal, the window, the authority that decides,
  and the guarantee that funds are not irreversibly moved before the appeal
  window closes.
- **Accounting invariants:** conservation of bonded funds across
  bond/slash/unbond, no double-slash of the same fault, and that slashed funds
  have a defined destination.
- **Migration plan:** how existing unbonded oracles transition, whether
  participation is grandfathered, and the versioned rollout.

**Validation evidence required in the PR:**

- Property tests for the accounting invariants (conservation, no double-slash,
  appeal-window protection) and unit tests for each fault criterion, including
  the case where a report is correct but late.
- A reproducible local run of the contract and backend test suites, with
  commands and output recorded in the PR description.
- Confirmation that no production keys, secrets, or live-network transactions
  are included.

### #411 — Deterministic contract-side settlement quote view

**Status:** implementation-ready once the parity tests below exist.

**Affected boundaries:** a new read-only contract view (quote) entry point, the
settlement/claim code path it must share, and any backend or frontend caller
that displays an estimate.

**Requirements:**

- The quote view is **read-only** and has no state-mutating side effects.
- Fee computation, rounding, and eligibility checks in the quote must be
  produced by the **same code path** as settlement, not a parallel
  reimplementation. Any divergence is a bug.
- The quote must be deterministic: identical inputs produce identical outputs
  regardless of caller, ledger time within the same validity window, or
  invocation order.
- Eligibility semantics (e.g. already-claimed, expired, paused, insufficient
  balance) must match the claim path exactly, including the error surfaced.

**Parity guarantee and validation evidence required in the PR:**

- A test that, for a matrix of inputs (including rounding boundaries, zero and
  maximum amounts, and each ineligible state), asserts the quote output equals
  the amount actually transferred by a successful claim, and that ineligible
  inputs fail identically on both paths.
- A reproducible local run of the contract test suite with the exact commands
  and output recorded in the PR description.
- Documentation of the quote entry point in the contract interface reference,
  including that it is an estimate and that settlement remains authoritative.

### #412 — Bounded token-decimals discovery

**Status:** implementation-ready once the bounds and fallback behaviour below
are tested.

**Affected boundaries:** token metadata reads used for display, the backend's
amount formatting, and any API field that renders a human-readable amount.

**Requirements:**

- Decimals are discovered from token metadata **only for display**. All
  settlement, accounting, and storage continue to use integer base units and
  must never depend on the discovered decimals value.
- Metadata reads are **bounded**: a maximum decimals value, a maximum metadata
  payload size, and a bounded number of retries/timeouts. Out-of-range or
  malformed metadata is rejected rather than clamped silently.
- **Missing metadata:** the system falls back to a documented default (or
  renders base units with an explicit "unknown decimals" marker) and never
  blocks settlement or claims.
- **Changed metadata:** if a token's reported decimals change after
  configuration, the change is detected and surfaced to operators; stored
  base-unit amounts are unaffected and no historical amount is reinterpreted.
- Amount safety is preserved: no floating-point arithmetic is introduced into
  any settlement or accounting path.

**Validation evidence required in the PR:**

- Tests for: valid decimals, decimals at and beyond the configured bound,
  missing metadata, metadata that changes between reads, and oversized
  payloads — asserting that settlement amounts are byte-for-byte unchanged in
  every case.
- A reproducible local run of the backend and contract test suites with the
  exact commands and output recorded in the PR description.
- Operator documentation describing the fallback display behaviour and how a
  metadata change is detected.

### #470 — Capability-aware wallet adapter interfaces

**Status:** implementation-ready once the conformance tests below exist.

**Affected boundaries:** the SDK wallet adapter trait surface (identity,
network, signing, simulation, and unsupported-operation reporting), the
backend/frontend callers that consume adapters, and the SDK conformance test
suite.

**Requirements:**

- Every adapter exposes a stable **identity** (adapter name and version) and
  the **network** it targets (passphrase and network id). Callers must never
  infer the network from the RPC URL.
- **Signing** and **simulation** are separate capabilities. An adapter that can
  sign but cannot simulate must report simulation as unsupported rather than
  returning a fabricated result.
- **Unsupported operations** are reported explicitly through a typed
  "unsupported" error carrying the operation name and adapter identity — never
  as a generic failure, a silent no-op, or a panic.
- Capability discovery is read-only and deterministic: the same adapter
  reports the same capabilities for the lifetime of the process.
- Adapters must not log, persist, or transmit signing material; the interface
  accepts a signing request and returns a signed payload or a typed error.

**Conformance tests required in the PR:**

- A shared conformance suite run against every adapter implementation,
  asserting: identity and network are reported; unsupported operations return
  the typed unsupported error (not a panic or generic error); simulation
  results are never fabricated; and signing requests for a mismatched network
  are rejected before any signing material is touched.
- Negative cases: an adapter that claims a capability it does not implement
  fails conformance.

### #471 — Versioned client release manifest

**Status:** implementation-ready once the manifest tests below exist.

**Affected boundaries:** the SDK release artifacts, the published manifest
document, and any consumer that pins SDK versions or validates contract
compatibility.

**Requirements:**

- Each client release publishes a **manifest** recording: package versions,
  the supported API range, the supported contract interface range, schema
  revisions, and content hashes of the release artifacts.
- Manifests are **immutable and retained historically** so any past release can
  be reproduced and verified; a new release adds a manifest and never rewrites
  an existing one.
- Consumers validate the manifest against the deployed contract's capability
  registry ([416](416-capability-registry.md)) and fail closed on a mismatch.
- The manifest contains no secrets and no live-network identifiers.

**Validation evidence required in the PR:**

- Tests asserting: a manifest round-trips through the parser; a manifest with a
  missing required field or a hash that does not match the artifact is
  rejected; and a historical manifest remains parseable after a newer release
  is added.
- A reproducible local run of the manifest validation command with output
  recorded in the PR description.

### #476 — Long-duration indexer replay soak test

**Status:** implementation-ready once the soak harness below exists.

**Affected boundaries:** the backend indexer's event ingestion and checkpoint
storage, and the CI/nightly job that runs the soak.

**Requirements:**

- The soak replays **multi-day** event streams (synthetic or recorded fixtures,
  never live-network data) while concurrent readers query indexed state and the
  indexer is restarted mid-replay.
- Assertions: checkpoints are **monotonic** (never move backwards across
  restarts), **no events are lost or double-applied**, memory stays within a
  documented bound over the run, and the indexer **recovers** to the correct
  checkpoint after each restart.
- The soak is bounded in runtime and runs on a schedule (nightly), not on every
  pull request; a short-duration variant may run per PR.

**Validation evidence required in the PR:**

- The soak harness with the assertions above, plus a recorded short-duration
  run (commands and output) in the PR description.
- Documentation of the memory bound and the restart schedule used by the
  nightly job.

### #484 — Token callback failures across settlement operations

**Status:** implementation-ready once the failure-matrix tests below exist.

**Affected boundaries:** every contract path that moves tokens — stake,
claim, refund, and treasury — and the token interface they call. No contract
interface change is required; the behaviour below is the contract's existing
atomicity guarantee made explicit and tested.

**Requirements:**

- **Atomicity:** each settlement operation is all-or-nothing. If any token
  transfer (or callback) in an operation reverts, the entire operation reverts:
  no partial state writes, no partial token movements, no emitted events.
- **Revert propagation:** a token transfer revert must surface as a contract
  error, never be swallowed, downgraded to a warning, or converted into a
  success with a zero amount.
- **Nonstandard token behaviour:** tokens that return `false` instead of
  reverting, return a non-boolean value, return success without moving funds,
  or invoke a reentrant callback must be handled fail-closed. A transfer that
  does not demonstrably move the expected amount is treated as a failure.
- **Reentrancy:** a token callback that re-enters a settlement entry point
  must be rejected; no nested settlement may observe or mutate intermediate
  state.
- **Escrow conservation:** across every path, the sum of tokens held by the
  contract equals the sum of recorded obligations (stakes, unclaimed claims,
  refunds owed, treasury accruals) before and after any failed operation. A
  failed operation leaves this invariant exactly as it found it.
- **Treasury path:** a failed treasury transfer must not leave fees recorded
  as collected while the tokens remain in escrow, and must not block or
  corrupt the user-facing claim/refund that triggered it.

**Validation evidence required in the PR:**

- A failure-matrix test suite covering stake, claim, refund, and treasury
  paths against: a token that reverts on transfer, a token that returns
  `false`, a token that returns a non-boolean, a token that reports success
  without moving funds, and a token that re-enters during transfer. Each case
  asserts the operation fails, contract state is byte-for-byte unchanged, no
  events were emitted, and the escrow-conservation invariant holds.
- A reproducible local run of the contract test suite with the exact commands
  and output recorded in the PR description.
- Confirmation that no production keys, secrets, or live-network transactions
  are included.

### #478 — Rust undefined-behavior and concurrency analysis jobs

**Status:** implementation-ready once the jobs below are pinned and documented.

**Affected boundaries:** the Rust crates in `contracts/` and `backend/`, and
the CI workflow that runs the analysis jobs.

**Requirements:**

- Run focused **Miri** and/or sanitizer (e.g. ThreadSanitizer/AddressSanitizer)
  jobs with **pinned toolchain versions**, a **bounded runtime**, and
  **explicit coverage exclusions** documented in the workflow.
- Exclusions must be justified (e.g. crates that cannot run under Miri due to
  FFI or unsupported syscalls) and listed in the job configuration, not
  silently skipped.
- Jobs are reproducible locally with the same pinned toolchain; failures block
  merge for the covered crates.

**Validation evidence required in the PR:**

- The workflow/job definitions with pinned versions, runtime bounds, and the
  exclusion list.
- A reproducible local run of the analysis command(s) with output recorded in
  the PR description, and confirmation that no live-network access or
  production secrets are involved.

### #475 — Worst-case Soroban ceiling benchmarks

**Status:** implementation-ready once the ceiling benchmarks and the budget
check below pass.

**Affected boundaries:** the contract's storage layout and entry points that
scale with market size (outcome count, participant count, TTL extensions,
oracle state, and settlement), and the CI job that enforces the documented
ceilings.

**Requirements:**

- The benchmark exercises the **worst-case market state** in a single run:
  the maximum supported number of outcomes, the maximum number of
  participants, the maximum TTL extensions, the full oracle state, and
  settlement — measured together, not in isolation, so that combined resource
  usage is what is bounded.
- Each measured ceiling (CPU instructions, memory, ledger read/write entries,
  and transaction size) is recorded in
  [475 — Worst-case Soroban ceiling benchmarks](475-soroban-ceilings.md)
  together with the protocol limit it is compared against and the remaining
  margin.
- The check **fails before protocol limits are approached**: the documented
  ceilings must leave a defined safety margin below the Soroban protocol
  limits, and the budget check exits non-zero when a measured value exceeds
  its documented ceiling or the margin is eroded.
- Benchmarks run locally against the contract crate only; no live-network
  access or production secrets are involved.

**Validation evidence required in the PR:**

- The ceiling benchmark tests and the budget check script, with the documented
  ceilings and margins updated in
  [475 — Worst-case Soroban ceiling benchmarks](475-soroban-ceilings.md).
- A reproducible local run with the exact command and its output recorded in
  the PR description:

```bash
cargo test -p predifi-contract --lib gas_budget_tests -- --nocapture --test-threads=1 | python3 scripts/check_gas_budgets.py
```

- Confirmation that no production keys, secrets, or live-network transactions
  are included.

### Reproducible validation commands

Run from the repository root; record the exact commands and their output in
the pull request description:

```bash
# Contract crate tests (threshold admin, oracle bond, quote parity, decimals bounds)
cargo test --manifest-path contracts/Cargo.toml

# #484 — token callback failure matrix and escrow conservation
cargo test --manifest-path contracts/Cargo.toml token_callback

# Backend contract integration tests
cargo test --manifest-path backend/Cargo.toml contract

# Formatting and lint gates
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings

# #470 — wallet adapter conformance suite
cargo test --manifest-path sdk/Cargo.toml wallet_adapter_conformance

# #471 — client release manifest validation
cargo test --manifest-path sdk/Cargo.toml release_manifest

# #476 — short-duration indexer replay soak (nightly runs the multi-day variant)
cargo test --manifest-path backend/Cargo.toml indexer_replay_soak -- --ignored

# #478 — pinned UB/concurrency analysis (see workflow for the exclusion list)
cargo +nightly miri test --manifest-path contracts/Cargo.toml
RUSTFLAGS="-Zsanitizer=thread" cargo +nightly test --manifest-path backend/Cargo.toml --target x86_64-unknown-linux-gnu

# #475 — worst-case Soroban ceiling benchmarks and budget check
cargo test -p predifi-contract --lib gas_budget_tests -- --nocapture --test-threads=1 | python3 scripts/check_gas_budgets.py
```

Evidence is not accepted if it was produced against a live network, if it
includes production secrets, or if the commands above were not run on the
commit under review.

---

## CreatorBondLifecycle

**Owner:** contract-oncall · **Severity:** high

**User impact:** A market creator's refundable bond is held, refunded, or
forfeited incorrectly. Creators may see funds locked longer than expected, or
markets may be published without the bond that backs them.

**Model (see RFC 0002 for the normative rules):**
- A creator posts a refundable bond when creating a market. The bond is held
  by the contract, not by the backend, and is recorded per market ID.
- **Refund** is the default outcome: the bond returns to the creator when the
  market reaches a valid terminal state (resolved, or cancelled through the
  normal admin path) within the lifecycle window.
- **Forfeit** happens only on objectively verifiable outcomes, never on
  subjective judgement:
  1. the market is abandoned — it passes its resolution deadline with no
     resolution submitted and no admin cancellation; or
  2. the market is invalid — resolution is submitted with an invalid-market
     outcome that the contract can verify against its own state.
- Forfeited bonds are routed per RFC 0002 (treasury and/or LP compensation);
  the routing is fixed at forfeit time and is auditable on-chain.

**Appeals:**
1. A creator may appeal a forfeit within the appeal window defined in RFC 0002
   by submitting an on-chain appeal with the disputed market ID.
2. Appeals are reviewed by the contract maintainers using the evidence
   recorded on-chain (deadlines, resolution submissions, cancellation events).
   Off-chain evidence is not accepted as a basis for reversing a forfeit.
3. An upheld appeal returns the bond to the creator; a rejected appeal leaves
   the forfeit in place. Both outcomes emit an event so the backend can
   reconcile.

**Abuse resistance:**
- Bonds must be large enough to make spam markets uneconomic; the minimum is a
  contract parameter, not a backend setting.
- Bond amounts are per-market and immutable after creation, so a creator cannot
  reduce exposure after publishing.
- Forfeit triggers are derived only from contract state, so neither the backend
  nor an admin can forfeit a bond arbitrarily.
- Repeated abandonment by the same creator is visible on-chain and is the input
  to any future rate-limiting design; do not add off-chain blacklists as a
  mitigation.

**Accessibility impact:** creators must fund a bond before publishing, which
raises the cost of entry. Document the minimum bond and refund timeline in
creator-facing material whenever the parameter changes.

**Diagnosis:**
1. Compare the market's bond record on-chain with the backend's view:
   `GET /api/v1/pools/<id>` includes bond status when the backend is on a
   compatible release.
2. Check the market's resolution deadline and whether a resolution or
   cancellation event exists after it.
3. Check for appeal events on the market ID before assuming a forfeit is final.

**Safe mitigation:**
1. **Backend shows the wrong bond status:** roll back the backend release; do
   not attempt to move funds.
2. **Bond parameter misconfigured at deploy:** follow the contract change
   workflow in the [maintainer handbook](../maintainer-handbook.md). Do not
   change bond parameters on a live contract without maintainer approval.
3. **Suspected incorrect forfeit:** open an appeal per the process above
   rather than calling admin functions directly.

**Verification:** For a sample of recently created markets, the on-chain bond
record matches `GET /api/v1/pools/<id>`, and refund/forfeit events reconcile
with treasury balances.

**Rollback:** Restore the previous backend release or contract ID. Bond state
is on-chain and is not rolled back by a backend deploy.

**Escalation:** Page `@Web3Novalabs/maintainers` for any suspected incorrect
forfeit or appeal dispute. Otherwise, not mitigated in 30 minutes → secondary
contract-oncall and backend-oncall.

---

## PerMarketRevenueReconciliation

**Owner:** contract-oncall · **Severity:** medium

**User impact:** Protocol fees or referral allocations are attributed to the
wrong market, or the per-market view does not match treasury totals. Users are
not directly blocked, but revenue reporting and payouts become unauditable.

**Model (see RFC 0002 for the normative rules):**
- Every protocol fee and referral allocation is recorded against the
  originating market ID at the point the contract moves the tokens.
- The per-market view is derived from those records and must reconcile with
  actual token movements and with treasury totals over the same window.
- Reconciliation is a read-only operation; it never moves funds.

**Diagnosis:**
1. Compare the per-market totals for a window against treasury balance deltas
   for the same window.
2. Check for markets whose fees were recorded but whose token movement is
   missing (or vice versa) — this indicates a partial failure or a backend
   release that predates per-market attribution.
3. Check whether the contract was upgraded mid-window; attribution records
   before and after an upgrade may use different event shapes.

**Safe mitigation:**
1. **Attribution mismatch after a deploy:** roll back the backend release and
   re-run reconciliation for the affected window.
2. **Contract-side attribution bug:** do not adjust treasury balances manually.
   Follow the contract change workflow in the
   [maintainer handbook](../maintainer-handbook.md) for the forward fix.

**Verification:** Per-market fee and referral totals for the window equal the
treasury delta for the same window, and the reconciliation report is attached
to the incident.

**Rollback:** Restore the previous backend release; on-chain attribution
records are immutable.

**Escalation:** Not mitigated in 30 minutes → secondary contract-oncall and
backend-oncall. Escalate to maintainers if treasury totals themselves are
inconsistent.

---

## RequestDeadlinesInContractOperations

**Owner:** contract-oncall · **Severity:** medium

**User impact:** Contract reads and writes issued by the backend hang instead
of failing fast, tying up request handlers and connection pools. Users see
slow or stuck pages rather than a clear retryable error.

**Model (see RFC 0002 for the normative rules):**
- Each inbound request carries a deadline budget that is propagated to
  Postgres, Redis, and Soroban RPC calls. When the budget expires, in-flight
  work is cancelled and the caller receives a stable retryable error.
- Deadline expiry is not a contract failure: the contract state is unchanged
  and the operation can be retried safely.

**Diagnosis:**
1. Look for deadline-expiry errors in logs:
   `{job="predifi", service="backend"} |~ "(?i)(deadline|budget|timeout)" | level="WARN"`
2. Check whether expiries cluster on contract calls — that points at RPC
   latency, not at the contract.
3. Confirm the RPC provider's latency and error rate before assuming a
   contract-side problem.

**Safe mitigation:**
1. **RPC latency:** switch `PREDIFI_STELLAR_RPC_URL` to the backup provider
   and restart instances one at a time.
2. **Deadline budget too tight for a known-slow call:** raise the budget via
   configuration only after confirming the call is genuinely slow, and record
   the change in the incident.

**Verification:** Deadline-expiry rate returns to baseline and no request
handlers remain stuck past their budget.

**Rollback:** Restore the previous deadline configuration and restart.

**Escalation:** Not mitigated in 30 minutes → secondary contract-oncall and
backend-oncall.

---

## ContractInteractionFailures

**Owner:** contract-oncall · **Severity:** critical

**User impact:** The backend cannot read or verify contract state. Pool totals,
resolutions, and claim status in the app may not match the chain. Users can
still sign transactions with their wallet, but the app may show wrong numbers
before and after.

**Dashboards & queries:**
- Failures by call: `sum by (query_type) (rate(app_db_queries_total{query_type=~".*contract.*", result="error"}[5m]))`
- RPC health: `GET /api/v1/health` (Soroban `getHealth` result).
- Logs (Loki): `{job="predifi", service="backend"} |~ "(?i)(soroban|rpc|contract)" | level="ERROR"`

**Diagnosis:**
1. Check RPC health and the provider status page. Timeouts or 429s point at the
   RPC, not the contract.
2. Errors that decode to a contract error code → look up the code in
   [`docs/ERROR_HANDLING_REFERENCE.md`](../ERROR_HANDLING_REFERENCE.md).
3. Check whether the contract was upgraded or the configured contract ID changed
   recently ([`docs/contract-upgrade-procedure.md`](../contract-upgrade-procedure.md)).
   A changed interface breaks the backend's calls.
4. Check whether the contract is paused (admin action) — reads that require an
   active contract will fail.

**Safe mitigation:**
1. **RPC problem:** switch `PREDIFI_STELLAR_RPC_URL` to the backup provider and
   restart instances one at a time.
2. **Wrong contract ID after a deploy:** roll back the backend release or
   restore the previous contract ID configuration.
3. **Contract interface change:** roll back the backend to the last release
   compatible with the deployed contract. Do **not** call admin or upgrade
   functions on the contract as a mitigation without maintainer approval.
   Follow the schema and contract change workflow in the
   [maintainer handbook](../maintainer-handbook.md) for the forward fix, and
   obtain release sign-off as described there before shipping it.

**Verification:** Contract error rate is 0 for 10 minutes and
`GET /api/v1/pools/<id>` for a recently active pool matches the chain.

**Rollback:** Restore the original RPC URL or contract ID and restart.

**Escalation:** Immediately page `@Web3Novalabs/maintainers` if you suspect
the contract itself is misbehaving (unexpected state, failed invariant, paused
without notice). Otherwise, not mitigated in 30 minutes → secondary
contract-oncall and backend-oncall.

---

## CapabilityRegistryMismatch

**Owner:** contract-oncall · **Severity:** high

**User impact:** The backend refuses to serve pool, resolution, or claim data
because the deployed contract's capability registry does not match the release
artifact the backend was built against. Reads fail closed; no funds are at
risk, but the app is unavailable for contract-backed views.

**Dashboards & queries:**
- Mismatches by reason: `sum by (reason) (rate(app_contract_capability_mismatch_total[5m]))`
- Registry probe: `GET /api/v1/health` (includes `contract.capability_registry`).
- Logs (Loki): `{job="predifi", service="backend"} |~ "(?i)(capability|registry|artifact)" | level="ERROR"`

**Diagnosis:**
1. Compare the `artifact_hash` reported by the contract with the hash embedded
   in the running backend release (see
   [416 — Contract capability registry](416-capability-registry.md)).
2. Check whether the contract was upgraded without a matching backend release,
   or the backend was rolled out ahead of the contract upgrade
   ([`docs/contract-upgrade-procedure.md`](../contract-upgrade-procedure.md)).
3. Check for a missing or unknown optional feature flag required by the backend
   (`required_features` in the registry).

**Safe mitigation:**
1. **Backend ahead of contract:** roll back the backend to the release matching
   the deployed contract's `artifact_hash`.
2. **Contract ahead of backend:** roll forward the backend to the release
   embedding the deployed contract's `artifact_hash`; do **not** downgrade the
   contract without maintainer approval.
3. Never bypass the mismatch check or disable registry validation in
   production configuration.

**Verification:** `app_contract_capability_mismatch_total` is flat for 10
minutes and `GET /api/v1/health` reports `contract.capability_registry.status = "ok"`.

**Rollback:** Restore the previous backend release (or contract ID
configuration) and restart.

**Escalation:** Not mitigated in 30 minutes → secondary contract-oncall and
backend-oncall; page `@Web3Novalabs/maintainers` if the contract's registry
entry points are missing or unreadable.

---

## TokenCallbackFailures

**Owner:** contract-oncall · **Severity:** high

**User impact:** A token transfer fails or behaves nonstandardly during a
stake, claim, refund, or treasury movement. Because settlement operations are
atomic, the user sees a failed transaction rather than a partial one; the risk
is a token that reports success without moving funds, which would break escrow
conservation if not rejected.

**Model (see [484 — Token callback failures](484-token-callback-failures.md)
for the normative rules):**
- Every settlement operation (stake, claim, refund, treasury) is all-or-nothing.
  A reverted transfer reverts the whole operation: no partial state, no partial
  token movement, no events.
- A token that returns `false`, returns a non-boolean, reports success without
  moving funds, or re-enters during transfer is treated as a failure
  (fail-closed).
- Escrow conservation holds at all times: tokens held by the contract equal
  recorded obligations (stakes, unclaimed claims, refunds owed, treasury
  accruals). A failed operation leaves the invariant exactly as it found it.

**Diagnosis:**
1. Identify the failing path from the transaction error and the token contract
   ID involved; check whether the token is a standard asset or a custom token
   with nonstandard return behaviour.
2. Confirm the operation reverted atomically: no state change and no events
   for the failed transaction.
3. Check escrow conservation for the affected pool: contract token balance
   equals the sum of recorded obligations.

**Safe mitigation:**
1. **Nonstandard token:** do not patch around it in the backend. Follow the
   contract change workflow in the
   [maintainer handbook](../maintainer-handbook.md) if the token must be
   supported.
2. **Suspected conservation break:** stop settlement for the affected pool via
   the documented pause path and page maintainers; do not move funds manually.

**Verification:** The failed operation left state and events unchanged, and
escrow conservation holds for the affected pool.

**Rollback:** No rollback is needed for a correctly reverted operation; restore
the previous backend release if the failure is surfaced incorrectly.

**Escalation:** Page `@Web3Novalabs/maintainers` for any suspected escrow
conservation break. Otherwise, not mitigated in 30 minutes → secondary
contract-oncall and backend-oncall.
