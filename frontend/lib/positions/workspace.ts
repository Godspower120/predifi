/**
 * Multi-position decision workspace (issue #452).
 *
 * Compares positions side by side using only documented API values. Missing
 * or stale inputs are surfaced as issues; nothing is silently estimated.
 */

import { getFreshness, type FreshnessState } from "@/lib/freshness";

export interface WorkspacePositionInput {
  poolId: string;
  /** Market deadline (ISO string / epoch ms) from the API, if reported. */
  deadline?: string | number | null;
  /** Whether the API reports the position as claimable. */
  claimable?: boolean | null;
  /** Staked amount in token base units, as reported by the API. */
  stake?: bigint | null;
  /** Last indexer checkpoint for this position. */
  lastIndexedAt?: string | number | null;
}

export type WorkspaceIssue = "missing-deadline" | "missing-claim-status" | "missing-stake" | "stale" | "unavailable";

export interface WorkspaceRow {
  poolId: string;
  deadlineMs: number | null;
  /** Milliseconds until the deadline; negative once passed; null when unknown. */
  msToDeadline: number | null;
  /** "yes"/"no" only when the API reported it, otherwise "unknown". */
  claimEligibility: "yes" | "no" | "unknown";
  stake: bigint | null;
  freshness: FreshnessState;
  issues: WorkspaceIssue[];
  /** True when any input is missing/stale; values must not be treated as final. */
  incomplete: boolean;
}

function toMs(value: string | number | null | undefined): number | null {
  if (value == null) return null;
  const ms = typeof value === "number" ? value : new Date(value).getTime();
  return Number.isNaN(ms) ? null : ms;
}

export function buildWorkspaceRow(input: WorkspacePositionInput, now: number = Date.now()): WorkspaceRow {
  const issues: WorkspaceIssue[] = [];
  const deadlineMs = toMs(input.deadline);
  if (deadlineMs == null) issues.push("missing-deadline");
  if (input.claimable == null) issues.push("missing-claim-status");
  if (input.stake == null) issues.push("missing-stake");

  const { state } = getFreshness(input.lastIndexedAt, now);
  if (state === "stale") issues.push("stale");
  if (state === "unavailable") issues.push("unavailable");

  return {
    poolId: input.poolId,
    deadlineMs,
    msToDeadline: deadlineMs == null ? null : deadlineMs - now,
    claimEligibility: input.claimable == null ? "unknown" : input.claimable ? "yes" : "no",
    stake: input.stake ?? null,
    freshness: state,
    issues,
    incomplete: issues.length > 0,
  };
}

/** Rows ordered by nearest upcoming deadline; unknown deadlines sort last. */
export function buildWorkspace(inputs: WorkspacePositionInput[], now: number = Date.now()): WorkspaceRow[] {
  return inputs
    .map((p) => buildWorkspaceRow(p, now))
    .sort((a, b) => {
      if (a.deadlineMs == null && b.deadlineMs == null) return 0;
      if (a.deadlineMs == null) return 1;
      if (b.deadlineMs == null) return -1;
      return a.deadlineMs - b.deadlineMs;
    });
}
