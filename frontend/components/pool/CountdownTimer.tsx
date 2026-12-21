"use client";

import { useEffect, useState } from "react";
import { cn } from "@/lib/utils";

export interface CountdownTimerProps {
  /** Unix timestamp (seconds) when the pool closes. */
  endTime: number;
  /**
   * Unix timestamp (seconds) of the claim deadline. When provided, the timer
   * keeps counting down past `endTime` until the deadline is reached.
   */
  claimDeadline?: number;
  /**
   * Unix timestamp (seconds) of the effective claim deadline after any
   * governance-approved outage extension. Defaults to `claimDeadline`.
   */
  extendedClaimDeadline?: number;
  className?: string;
  onExpire?: () => void;
  /** Fired once when the claim deadline (including extensions) is reached. */
  onClaimDeadlineReached?: () => void;
  /**
   * Injectable clock returning the current time in milliseconds since the Unix
   * epoch. Defaults to `Date.now`. Tests can pass a controllable clock to drive
   * the countdown deterministically without sleeps.
   */
  now?: () => number;
  /**
   * Poll interval in milliseconds for re-reading the clock. Defaults to 1_000.
   * Set to `0` to disable polling (useful when the clock is driven externally).
   */
  tickIntervalMs?: number;
}

function parts(remaining: number) {
  const s = Math.max(0, remaining);
  const days = Math.floor(s / 86_400);
  const hours = Math.floor((s % 86_400) / 3_600);
  const minutes = Math.floor((s % 3_600) / 60);
  const seconds = s % 60;
  return { days, hours, minutes, seconds, total: s };
}

function pad(n: number) {
  return String(n).padStart(2, "0");
}

/**
 * Live countdown to pool close. Pulses when under 1 hour remains.
 *
 * When a claim deadline is supplied, the timer continues past pool close and
 * counts down to the effective claim deadline (including any outage
 * extension). Once the deadline passes, unclaimed funds become eligible for
 * governance-directed disposition.
 */
export function CountdownTimer({
  endTime,
  claimDeadline,
  extendedClaimDeadline,
  className,
  onExpire,
  onClaimDeadlineReached,
  now: readNow = Date.now,
  tickIntervalMs = 1_000,
}: CountdownTimerProps) {
  const [now, setNow] = useState(() => Math.floor(readNow() / 1000));

  const effectiveDeadline = extendedClaimDeadline ?? claimDeadline;
  const hasClaimDeadline = typeof effectiveDeadline === "number";
  const isExtended =
    typeof extendedClaimDeadline === "number" &&
    typeof claimDeadline === "number" &&
    extendedClaimDeadline > claimDeadline;

  const target = hasClaimDeadline ? effectiveDeadline : endTime;
  const remaining = parts(target - now);
  const expired = remaining.total <= 0;
  const poolClosed = endTime - now <= 0;
  const claimDeadlineReached = hasClaimDeadline && expired;

  useEffect(() => {
    setNow(Math.floor(readNow() / 1000));
    if (tickIntervalMs <= 0) return;
    const id = setInterval(
      () => setNow(Math.floor(readNow() / 1000)),
      tickIntervalMs,
    );
    return () => clearInterval(id);
  }, [readNow, tickIntervalMs]);

  useEffect(() => {
    if (poolClosed) onExpire?.();
  }, [poolClosed, onExpire]);

  useEffect(() => {
    if (claimDeadlineReached) onClaimDeadlineReached?.();
  }, [claimDeadlineReached, onClaimDeadlineReached]);

  if (expired) {
    return (
      <div className={cn("text-sm font-medium text-zinc-500", className)}>
        {hasClaimDeadline ? "Claim deadline passed" : "Market closed"}
      </div>
    );
  }

  const urgent = remaining.total < 3_600;
  const phaseLabel = hasClaimDeadline && poolClosed ? "Claim window" : "Time remaining";

  return (
    <div
      className={cn(
        "flex flex-col gap-1 font-mono text-sm",
        urgent && "animate-pulse text-amber-400",
        className,
      )}
      aria-live="polite"
      aria-label={`${phaseLabel} ${remaining.days} days ${remaining.hours} hours ${remaining.minutes} minutes ${remaining.seconds} seconds`}
    >
      <div className="flex items-center gap-2">
        {remaining.days > 0 && (
          <Unit label="d" value={remaining.days} />
        )}
        <Unit label="h" value={remaining.hours} />
        <Unit label="m" value={remaining.minutes} />
        <Unit label="s" value={remaining.seconds} />
      </div>
      {hasClaimDeadline && poolClosed && (
        <span className="text-[10px] uppercase tracking-wide text-zinc-400">
          {isExtended ? "Claim window (extended)" : "Claim window"}
        </span>
      )}
    </div>
  );
}

function Unit({ label, value }: { label: string; value: number }) {
  return (
    <span className="inline-flex items-baseline gap-0.5 rounded-md bg-white/5 px-2 py-1">
      <span className="text-base font-semibold text-white tabular-nums">
        {pad(value)}
      </span>
      <span className="text-[10px] uppercase text-zinc-500">{label}</span>
    </span>
  );
}
