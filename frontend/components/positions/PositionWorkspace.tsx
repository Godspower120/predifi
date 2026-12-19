"use client";

import { buildWorkspace, type WorkspacePositionInput } from "@/lib/positions/workspace";

export interface PositionWorkspaceProps {
  positions: WorkspacePositionInput[];
}

const ISSUE_LABELS: Record<string, string> = {
  "missing-deadline": "Deadline not reported",
  "missing-claim-status": "Claim status not reported",
  "missing-stake": "Stake not reported",
  stale: "Data is stale",
  unavailable: "Freshness unavailable",
};

/** Compares multiple positions; incomplete inputs are flagged, never estimated. */
export function PositionWorkspace({ positions }: PositionWorkspaceProps) {
  const rows = buildWorkspace(positions);

  if (rows.length === 0) {
    return <p role="status">No positions to compare.</p>;
  }

  return (
    <table aria-label="Position comparison">
      <thead>
        <tr>
          <th scope="col">Pool</th>
          <th scope="col">Deadline</th>
          <th scope="col">Claim eligible</th>
          <th scope="col">Stake</th>
          <th scope="col">Notes</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((row) => (
          <tr key={row.poolId}>
            <th scope="row">{row.poolId}</th>
            <td>{row.deadlineMs == null ? "Unknown" : new Date(row.deadlineMs).toLocaleString()}</td>
            <td>{row.claimEligibility}</td>
            <td>{row.stake == null ? "Unknown" : row.stake.toString()}</td>
            <td>{row.incomplete ? row.issues.map((i) => ISSUE_LABELS[i]).join("; ") : "Complete"}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}
