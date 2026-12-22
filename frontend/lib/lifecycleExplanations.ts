// frontend/lib/lifecycleExplanations.ts

/**
 * Shared localization catalog for market lifecycle state explanations.
 *
 * Each entry provides reviewed copy describing:
 * - what the state means,
 * - what actions remain possible,
 * - the next expected transition,
 * - the authoritative source for that transition.
 *
 * Keep all copy in this single catalog so it can be reviewed and localized
 * in one place. Unknown/future states fall back to a safe generic explanation.
 */

export type LifecycleState =
  | 'open'
  | 'closing_soon'
  | 'closed'
  | 'resolving'
  | 'resolved'
  | 'claimable'
  | 'claimed'
  | 'claim_expired'
  | 'disputed'
  | 'cancelled';

export interface LifecycleExplanation {
  /** The lifecycle state this explanation describes. */
  state: string;
  /** Human-readable label for the state. */
  label: string;
  /** Reviewed description of what the state means. */
  description: string;
  /** What actions remain possible in this state. */
  remainingActions: string;
  /** The next expected transition, or a description of the terminal state. */
  nextTransition: string;
  /** The authoritative source for the next transition. */
  authoritativeSource: string;
  /** Whether this is a terminal state with no further transitions. */
  terminal: boolean;
}

const CATALOG: Record<LifecycleState, LifecycleExplanation> = {
  open: {
    state: 'open',
    label: 'Open',
    description: 'The market is accepting predictions and participants can take positions.',
    remainingActions: 'You can place or adjust your position until the market closes.',
    nextTransition: 'The market will move to "Closing soon" as the close time approaches.',
    authoritativeSource: 'Market close time recorded on-chain by the market contract.',
    terminal: false,
  },
  closing_soon: {
    state: 'closing_soon',
    label: 'Closing soon',
    description: 'The market is nearing its close time and will stop accepting predictions shortly.',
    remainingActions: 'You can still place or adjust your position, but only briefly.',
    nextTransition: 'The market will move to "Closed" once the close time is reached.',
    authoritativeSource: 'Market close time recorded on-chain by the market contract.',
    terminal: false,
  },
  closed: {
    state: 'closed',
    label: 'Closed',
    description: 'The market is no longer accepting predictions and is awaiting resolution.',
    remainingActions: 'No new positions can be taken. You can review your position while awaiting resolution.',
    nextTransition: 'The market will move to "Resolving" when resolution begins.',
    authoritativeSource: 'Resolution schedule published by the market operator and enforced by the resolution contract.',
    terminal: false,
  },
  resolving: {
    state: 'resolving',
    label: 'Resolving',
    description: 'The market outcome is being determined from the resolution source.',
    remainingActions: 'No positions can be changed. You can monitor resolution progress.',
    nextTransition: 'The market will move to "Resolved" once the outcome is confirmed.',
    authoritativeSource: 'Resolution oracle / data source configured for the market.',
    terminal: false,
  },
  resolved: {
    state: 'resolved',
    label: 'Resolved',
    description: 'The market outcome has been confirmed and payouts can be determined.',
    remainingActions: 'Winning positions can be claimed once claiming opens.',
    nextTransition: 'The market will move to "Claimable" when payouts become available.',
    authoritativeSource: 'Resolution result recorded on-chain by the resolution contract.',
    terminal: false,
  },
  claimable: {
    state: 'claimable',
    label: 'Claimable',
    description:
      'The market is resolved and payouts are available to claim until the claim deadline. ' +
      'If the claim window is extended because of a documented outage, the extended deadline is shown on the market.',
    remainingActions:
      'You can claim your payout if you hold a winning position. Claim before the deadline; ' +
      'funds left unclaimed after the deadline are disposed of only through an explicit governance decision, ' +
      'which is published on the market before any residual funds move.',
    nextTransition:
      'The market will move to "Claimed" once you claim your payout, or to "Claim expired" if the claim deadline passes.',
    authoritativeSource:
      'Payout calculation and claim deadline recorded on-chain by the market contract; ' +
      'any outage extension or residual-fund disposition is recorded by the governance contract.',
    terminal: false,
  },
  claimed: {
    state: 'claimed',
    label: 'Claimed',
    description: 'Your payout for this market has been claimed.',
    remainingActions: 'No further actions are required for this market.',
    nextTransition: 'This is a terminal state for your position; no further transitions are expected.',
    authoritativeSource: 'Claim transaction recorded on-chain by the market contract.',
    terminal: true,
  },
  claim_expired: {
    state: 'claim_expired',
    label: 'Claim expired',
    description:
      'The claim deadline for this market has passed and the claim window is closed. ' +
      'Any funds still unclaimed are held until governance records an explicit disposition decision.',
    remainingActions:
      'Claims are no longer accepted. You can review the published governance decision describing how residual funds are treated.',
    nextTransition:
      'This is a terminal state for claiming; residual funds move only once the governance decision is executed on-chain.',
    authoritativeSource:
      'Claim deadline recorded on-chain by the market contract and residual-fund disposition recorded by the governance contract.',
    terminal: true,
  },
  disputed: {
    state: 'disputed',
    label: 'Disputed',
    description: 'The market outcome has been disputed and is under review.',
    remainingActions: 'No positions can be changed while the dispute is reviewed.',
    nextTransition: 'The market will move to "Resolved" once the dispute is settled.',
    authoritativeSource: 'Dispute resolution process defined by the market governance contract.',
    terminal: false,
  },
  cancelled: {
    state: 'cancelled',
    label: 'Cancelled',
    description:
      'The market has been cancelled and will not resolve to an outcome. ' +
      'Cancellation may be an emergency cancellation, in which case every participant is compensated atomically: ' +
      'staked amounts are refunded, protocol fees are returned, and referral rewards are reversed so that ' +
      'escrowed funds are fully conserved across all participants.',
    remainingActions:
      'You can claim a refund of your position if applicable. Refunds, fee returns, and referral reversals ' +
      'are settled together in a single cancellation transaction, so no participant is paid at another\'s expense.',
    nextTransition: 'This is a terminal state; no further transitions are expected.',
    authoritativeSource:
      'Cancellation and its compensation breakdown recorded on-chain by the market contract.',
    terminal: true,
  },
};

const FALLBACK: LifecycleExplanation = {
  state: 'unknown',
  label: 'Unknown status',
  description: 'This market is in a status that is not yet recognized by this version of the app.',
  remainingActions: 'Available actions cannot be determined. Please refresh or update the app.',
  nextTransition: 'The next expected transition is unknown.',
  authoritativeSource: 'Refer to the market contract for the authoritative status.',
  terminal: false,
};

/**
 * Look up the reviewed explanation for a lifecycle state.
 * Unknown or future states return a safe fallback explanation.
 */
export function getLifecycleExplanation(state: string | null | undefined): LifecycleExplanation {
  if (!state) {
    return FALLBACK;
  }
  const key = state.toLowerCase() as LifecycleState;
  return CATALOG[key] ?? { ...FALLBACK, state };
}

/**
 * Build accessible announcement text for a status change.
 * Suitable for an aria-live region.
 */
export function getStatusAnnouncement(state: string | null | undefined): string {
  const explanation = getLifecycleExplanation(state);
  return `Market status changed to ${explanation.label}. ${explanation.description} ${explanation.remainingActions}`;
}

/**
 * All known lifecycle states, useful for tests and iteration.
 */
export const KNOWN_LIFECYCLE_STATES: LifecycleState[] = Object.keys(CATALOG) as LifecycleState[];

/**
 * Minimal clock abstraction used by lifecycle logic and tests.
 * All time-dependent lifecycle checks should read the current time from a clock
 * rather than calling `Date.now()` directly, so tests can drive deadlines
 * deterministically without sleeps.
 */
export interface Clock {
  /** Current time in milliseconds since the Unix epoch. */
  now(): number;
}

/**
 * Create a controllable clock for tests.
 *
 * The returned clock starts at `startMs` (defaults to the epoch) and only moves
 * when the test explicitly advances it, so boundary tests (immediately before,
 * at, and after a deadline) are fully deterministic and require no sleeps.
 *
 * @param startMs Initial time in milliseconds since the Unix epoch.
 */
export function createTestClock(startMs: number = 0): Clock & {
  /** Advance the clock by `deltaMs` milliseconds (must be non-negative). */
  advance(deltaMs: number): number;
  /** Set the clock to an absolute time in milliseconds since the Unix epoch. */
  set(timeMs: number): number;
} {
  let current = startMs;
  return {
    now: () => current,
    advance(deltaMs: number): number {
      if (!Number.isFinite(deltaMs) || deltaMs < 0) {
        throw new RangeError('Test clock can only advance by a finite, non-negative amount.');
      }
      current += deltaMs;
      return current;
    },
    set(timeMs: number): number {
      if (!Number.isFinite(timeMs)) {
        throw new RangeError('Test clock time must be a finite number.');
      }
      current = timeMs;
      return current;
    },
  };
}

/**
 * Resolve the lifecycle state for a market given its deadlines and the current
 * time from the supplied clock. Deadlines are inclusive: a market is still
 * `open`/`claimable` at the exact deadline instant and transitions only once
 * the clock is strictly past it.
 */
export interface LifecycleDeadlines {
  /** Close time of the market, in milliseconds since the Unix epoch. */
  closeAtMs: number;
  /** Claim deadline, in milliseconds since the Unix epoch (optional). */
  claimDeadlineMs?: number;
  /** Whether the market has been resolved on-chain. */
  resolved?: boolean;
  /** Whether the outcome is currently disputed. */
  disputed?: boolean;
  /** Whether the market has been cancelled. */
  cancelled?: boolean;
  /** Whether the position has already been claimed. */
  claimed?: boolean;
}

export function resolveLifecycleState(
  deadlines: LifecycleDeadlines,
  clock: Clock,
  closingSoonWindowMs: number = 60 * 60 * 1000,
): LifecycleState {
  if (deadlines.cancelled) {
    return 'cancelled';
  }
  if (deadlines.claimed) {
    return 'claimed';
  }
  if (deadlines.disputed) {
    return 'disputed';
  }
  const now = clock.now();
  if (deadlines.resolved) {
    if (deadlines.claimDeadlineMs !== undefined && now > deadlines.claimDeadlineMs) {
      return 'claim_expired';
    }
    return 'claimable';
  }
  if (now > deadlines.closeAtMs) {
    return 'closed';
  }
  if (now >= deadlines.closeAtMs - closingSoonWindowMs) {
    return 'closing_soon';
  }
  return 'open';
}