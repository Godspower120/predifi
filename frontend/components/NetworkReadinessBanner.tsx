import type { NetworkReadiness } from "@/lib/networkReadiness";

export function NetworkReadinessBanner({
  readiness,
  onRecheck,
}: {
  readiness: NetworkReadiness;
  onRecheck: () => void;
}) {
  if (readiness.mode !== "read-only") return null;
  return (
    <section
      role="status"
      aria-label="Network readiness"
      className="border-b border-amber-500/40 bg-amber-950 px-4 py-3 text-sm text-amber-100"
    >
      <strong>Read-only network.</strong> {readiness.reason}
      <button type="button" onClick={onRecheck} className="ml-3 underline underline-offset-4">
        Recheck readiness
      </button>
    </section>
  );
}
