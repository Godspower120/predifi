# Multi-position decision workspace

`PositionWorkspace` (`frontend/components/positions/PositionWorkspace.tsx`) compares
positions by deadline, claim eligibility and stake, using only values reported by the API.

- Missing deadline, claim status or stake is shown as "Unknown" and flagged; nothing is estimated.
- Indexer freshness uses `lib/freshness.ts`; stale or unavailable data marks the row incomplete.
- Rows are ordered by nearest deadline; unknown deadlines sort last.
