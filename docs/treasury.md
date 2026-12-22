# Treasury Withdrawal Authority & Limits

This document describes who may withdraw funds from the PrediFi protocol
treasury, what limits apply, and what happens if the withdrawing authority
becomes unavailable.

## Authority

All treasury withdrawal functions are restricted to the **Admin* — the
account holding **role 0** in the companion access-control contract.

The Admin must satisfy two checks before any withdrawal is executed:

1. `admin.require_auth()` — a valid Soroban authentication signature.
2. `Self::require_admin_role(&env, &admin, "fn_name")` — a cross-contract
   call to the access-control contract asserting role 0.

Unauthorised calls emit an `UnauthorizedAdminAttemptEvent` and return
`PredifiError::Unauthorized`.

The Admin may perform the following treasury operations:

| Function | Purpose |
|---|---|
| `set_treasury` | Repoint the treasury recipient address |
| `withdraw_treasury` | Sweep accrued protocol fees (or any unused liquidity) to a recipient |
| `emergency_withdraw` | Rescue any token balance from the contract (bypasses pause) |

## Limits

### Per-call limit

| Parameter | Value |
|---|---|
| Minimum withdrawal amount | `MIN_WITHDRAWAL_AMOUNT` = **1** (base token units / stroops) |
| Maximum withdrawal amount | The contract's current token balance for the requested token |

Withdrawals of zero or negative amount are rejected with `InvalidAmount`.
Requests exceeding the contract balance are rejected with `InsufficientBalance`.

### Per-period limit

**There is no per-period limit.** An admin may call `withdraw_treasury` any
number of times per ledger close without a cooldown, rate-limit, or cap.

## Treasury Fee Changes (Timelock & Caps)

To prevent governance from unexpectedly changing participant economics in a
single transaction, all treasury fee changes are observable and bounded.

### Fee caps

| Parameter | Value |
|---|---|
| Maximum treasury fee (BPS) | `MAX_TREASURY_FEE_BPS` = **1000** (10.00%) |
| Minimum fee (BPS) | `TREASURY_PSEUDO_MIN_FEE_BPS` = **0** |

Any proposel fee above `MAX_TREASURY_FEE_BPS` is rejected with
`PredifiError::FeeCapExceeded`.

### Timelock

Fee changes are split into two steps:

1. **Propose** — `admin` calls `propose_treasury_fee_change(new_fee_bps)`.
   The proposal is stored with an activation ledger timestamp of
   `now + min_delay`. No fee change takes effect yet.
2. **Activate** — after the delay has elapsed, admin calls
   `activate_treasury_fee_change()`. The fee is updated and the proposal
   is cleared.

| Parameter | Value |
|---|---|
| Minimum delay (ledgers) | `MIN_FEE_CHANGE_DELAY` = **17280** (1~'days) |

Attempting to activate before the delay elapses returns
`PredifiError::TimelockNotElapsed`.

### Cancellation

Authorized governance (the Admin) may cancel a pending proposal at any time
before activation via `cancel_treasury_fee_change()`. The proposal is discarded
and no fee change occurs.

### Fee snapshot for existing pools

Existing pools snapshot the treasury fee at the time the pool is created.
Subsequent fee changes do not retroactively alter the economics of already
created pools. The snapshoted fee is read from the pool record, not from the
current global treasury fee setting.

## Per-Market Protocol Revenue Accounting

Protocol fees and referral allocations are tracked per originating market so
that revenue can be audited and reconciled against actual token movements and
the treasury totals.

### Accounting model

Each market (pool) maintains its own revenue ledger, keyed by the market
identifier, with the following components:

| Component | Description |
|---|---|
| `gross_fee` | Total protocol fee accrued on the market, in base token units |
| `referral_alloc` | Portion of `gross_fee` allocated to referrers for this market |
| `net_protocol_revenue` | `gross_fee - referral_alloc`, the amount attributable to the treasury |
| `withdrawn` | Cumulative amount already swept from this market's revenue to the treasury recipient |

Invariants that must hold at all times:

1. `net_protocol_revenue == gross_fee - referral_alloc` for every market.
2. `referral_alloc <= gross_fee` for every market.
3. `withdrawn <= net_protocol_revenue` for every market.
4. The sum of `net_protocol_revenue` across all markets equals the treasury's
   accrued (unwithdrawn) protocol fee total, i.e. the treasury total is always
   the aggregate of the per-market ledgers and never diverges from them.
5. The fee rate applied to a market is the rate snapshotted at pool creation
   (see *Fee snapshot for existing pools*); later global fee changes do not
   retroactively alter a market's ledger.

Referral allocations are recorded at the same time as the fee they are derived
from, so a market's ledger is append-only with respect to accrual and only
`withdrawn` increases on treasury sweeps.

### Reconciliation procedure

Operators should reconcile per-market revenue against token movements and the
treasury totals on a regular cadence (e.g. per epoch or before any treasury
sweep). The procedure is:

1. **Snapshot the per-market ledgers.** Read `gross_fee`, `referral_alloc`,
   `net_protocol_revenue`, and `withdrawn` for every market.
2. **Aggregate.** Sum `net_protocol_revenue` and `withdrawn` across all
   markets. The aggregate `net_protocol_revenue - withdrawn` must equal the
   treasury's accrued protocol fee total reported by the contract.
3. **Reconcile against token movements.** For the token in question, compare
   the contract's token balance delta over the reconciliation window with the
   sum of (a) participant payouts, (b) referral payouts, and (c) treasury
   withdrawals recorded in the window. Any unexplained delta indicates a
   missing or duplicated ledger entry and must be investigated before the next
   sweep.
4. **Check invariants.** Assert invariants 1–4 above for every market. A
   violation is a hard failure: halt treasury withdrawals until resolved.
5. **Record evidence.** Persist the snapshot, the aggregates, and the token
   balance delta used for the reconciliation so the result is reproducible.

### Operator validation steps

To validate the accounting on a local or test network (never a live network
for routine validation):

1. Build and run the contract test suite, which includes focused tests for the
   per-market ledger invariants and reconciliation edge cases:

   ```sh
   cargo test
   ```

2. Deploy to a local Soroban network, create at least two markets with
   different snapshotted fee rates, place and settle bets so fees and referral
   allocations accrue, then run the reconciliation procedure above against the
   on-chain state and the token balance.
3. Perform a `withdraw_treasury` sweep and re-run the reconciliation; confirm
   `withdrawn` increased by exactly the swept amount for the originating
   markets and that the treasury aggregate decreased by the same amount.
4. Capture the command output and the before/after snapshots as reproducible
   validation evidence in the pull request.

### Migration and compatibility considerations

- Markets created before per-market accounting was introduced have no
  per-market ledger entries. Their accrued fees are attributed to the treasury
  aggregate only; operators must not expect per-market breakdowns for those
  markets. No on-chain migration is performed, and existing withdrawal
  behavior is unchanged.
- The per-market view is additive: existing treasury totals, fee caps,
  timelock, and withdrawal authority rules are unchanged, so clients that do
  not read the per-market ledger continue to work.
- Any future change to the ledger schema or to how referral allocations are
  derived is a versioned change and requires an approved design and migration
  plan before implementation.

## Token Callback Failures on Treasury Paths

Treasury sweeps move tokens out of the contract via the token contract's
transfer interface. A conforming token may invoke a recipient callback during
the transfer, and that callback can revert, consume unexpected resources, or
behave in a nonstandard way (for example by returning a success value without
moving funds, or by re-entering the protocol). The treasury paths must remain
safe under all of these conditions.

### Expected behavior

| Path | Callback reverts | Nonstandard token behavior |
|---|---|---|
| `withdraw_treasury` | The whole call reverts; no ledger entry is updated and no balance moves | Treated as a failed sweep; the call reverts |
| `emergency_withdraw` | The whole call reverts; no balance moves | Treated as a failed sweep; the call reverts |
| `set_treasury` | Not applicable (no token transfer) | Not applicable |

Because Soroban rolls back all state changes made by a failed invocation, a
reverting callback leaves the contract exactly as it was before the call:
per-market `withdrawn` counters, the treasury aggregate, and the contract's
token balance are unchanged. Callers must not assume a partial sweep is
possible; a sweep either completes in full or has no effect.

### Escrow conservation invariant

For every settlement operation that touches escrow — stake, claim, refund,
and treasury sweep — the following must hold before and after the call:

1. The contract's token balance equals the sum of all outstanding escrowed
   stakes, unclaimed payouts, accrued referral allocations, and accrued
   (unwithdrawn) protocol fees.
2. A failed operation (including any token callback revert) changes neither
   the token balance nor any of the ledger components above.
3. A successful operation moves value only between the components listed in
   (1); no value is created or destroyed.

These invariants are exercised by the focused test suite covering transfer
reverts and nonstandard token behavior across the stake, claim, refund, and
treasury paths.

### Validation steps

To reproduce the callback-failure coverage on a local or test network (never
a live network for routine validation):

1. Run the focused callback-failure tests together with the full suite:

   ```sh
   cargo test
   ```

2. Deploy to a local Soroban network with a test token that can be configured
   to revert on transfer (or to skip the actual balance movement while
   returning success).
3. Create a market, place stakes, and settle it so that fees and referral
   allocations accrue.
4. Configure the token to revert on transfer, then attempt `withdraw_treasury`
   and `emergency_withdraw`. Confirm both calls fail and that the contract
   token balance, per-market `withdrawn`, and the treasury aggregate are
   unchanged.
5. Repeat steps 3–4 for the claim and refund paths, confirming that a
   reverting transfer leaves escrow balances and payout records untouched.
6. Disable the failure injection and re-run the sweeps; confirm the
   reconciliation procedure in *Per-Market Protocol Revenue Accounting*
   passes.
7. Capture the command output, the injected-failure configuration, and the
   before/after snapshots as reproducible validation evidence in the pull
   request.

### Compatibility notes

- No new authority, limit, or storage schema is introduced by this behavior;
  it documents and tests the existing atomicity guarantees of the treasury
  paths.
- Tokens that do not conform to the expected transfer semantics are not
  supported for treasury sweeps; operators should validate the token contract
  before configuring it as the treasury token.

## Unavailable Authority

The contract does **not** implement a multi-signature scheme, a timelock,
or any on-chain recovery mechanism that bypasses the Admin role.

If the Admin private key is lost or the Admin is otherwise unavailable:

- **Funds already withdrawn** to the configured treasury address remain
  accessible to whoever controls that address.
- **Funds still in the contract** cannot be recovered — both
  `withdraw_treasury` and `emergency_withdraw` require the Admin role, and
  there is no fallback path.
- -*Pausing the contract** does not help: `emergency_withdraw` bypasses the
  pause check but still requires the Admin role.

Operators should secure the Admin key off-chain (e.g. multi-sig, hardware
wallet, or a well-rehearsed key-recovery process) because the contract
provides no on-chain mechanism to replace or recover the Admin.
