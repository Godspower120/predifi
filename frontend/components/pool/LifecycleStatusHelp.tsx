'use client';

import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { useAnnounce } from '@/hooks/useAnnounce';
import {
  getLifecycleStatusCopy,
  type LifecycleStatusCopy,
} from '@/lib/i18n/lifecycleStatusCatalog';

export interface LifecycleStatusHelpProps {
  /** Raw lifecycle status key coming from the API (may be an unknown future value). */
  status: string;
  /** Optional override for the visible label. */
  label?: string;
  /** Optional className applied to the wrapper element. */
  className?: string;
  /** When true, announces status changes via the live region. Defaults to true. */
  announceChanges?: boolean;
  /**
   * Optional clock override returning the current time in milliseconds since
   * the epoch. Intended for deterministic tests of deadline boundaries; when
   * omitted the component uses `Date.now()`.
   */
  now?: () => number;
}

export type DeadlineState = 'none' | 'before' | 'at' | 'after';

/**
 * Renders a market lifecycle status label with an accessible help popover
 * explaining what the state means, the next expected transition, and the
 * authoritative source for that information.
 *
 * All copy is sourced from the shared localization catalog so that
 * explanations stay consistent across the product.
 */
export function LifecycleStatusHelp({
  status,
  label,
  className,
  announceChanges = true,
  now: nowOverride,
}: LifecycleStatusHelpProps) {
  const [open, setOpen] = useState(false);
  const wrapperRef = useRef<HTMLSpanElement | null>(null);
  const popoverId = useId();
  const announce = useAnnounce();

  const copy: LifecycleStatusCopy = useMemo(
    () => getLifecycleStatusCopy(status),
    [status],
  );

  const isUnknown = copy.isFallback === true;
  const visibleLabel = label ?? copy.label;

  // Optional protocol-policy sections (claim expiry, outage extensions,
  // residual-fund disposition, emergency-cancellation compensation). These are
  // only rendered when the catalog provides copy for the current status, so
  // existing statuses keep their current presentation.
  const policySections = useMemo(
    () =>
      [
        copy.claimExpiry && {
          key: 'claim-expiry',
          heading: copy.claimExpiry.heading,
          body: copy.claimExpiry.body,
        },
        copy.outageExtension && {
          key: 'outage-extension',
          heading: copy.outageExtension.heading,
          body: copy.outageExtension.body,
        },
        copy.residualFunds && {
          key: 'residual-funds',
          heading: copy.residualFunds.heading,
          body: copy.residualFunds.body,
        },
        copy.emergencyCancellation && {
          key: 'emergency-cancellation',
          heading: copy.emergencyCancellation.heading,
          body: copy.emergencyCancellation.body,
        },
      ].filter(
        (section): section is { key: string; heading: string; body: string } =>
          Boolean(section),
      ),
    [
      copy.claimExpiry,
      copy.outageExtension,
      copy.residualFunds,
      copy.emergencyCancellation,
    ],
  );

  // Announce status changes to assistive technology.
  const previousStatusRef = useRef<string | null>(null);
  useEffect(() => {
    if (!announceChanges) {
      previousStatusRef.current = status;
      return;
    }
    if (previousStatusRef.current !== null && previousStatusRef.current !== status) {
      announce(copy.announcement);
    }
    previousStatusRef.current = status;
  }, [status, copy.announcement, announce, announceChanges]);

  // Deterministic deadline boundary tracking. When the catalog copy for the
  // current status carries a deadline, we evaluate it against a controllable
  // clock (injectable via `now` for tests) so that "before", "at", and "after"
  // the deadline can be asserted without relying on sleeps or wall-clock time.
  const [clockTick, setClockTick] = useState(0);
  const now = typeof nowOverride === 'function' ? nowOverride() : Date.now();
  const deadline = copy.deadline ?? null;
  const deadlineState = useMemo<DeadlineState>(() => {
    if (!deadline) return 'none';
    const deadlineMs = new Date(deadline).getTime();
    if (Number.isNaN(deadlineMs)) return 'none';
    if (now < deadlineMs) return 'before';
    if (now === deadlineMs) return 'at';
    return 'after';
  }, [deadline, now, clockTick]);

  // Re-evaluate the deadline boundary on a timer only when a real clock is in
  // use. Tests inject `now` and drive re-renders directly, so no timers fire.
  useEffect(() => {
    if (!deadline || typeof nowOverride === 'function') return;
    const deadlineMs = new Date(deadline).getTime();
    if (Number.isNaN(deadlineMs)) return;
    const delay = deadlineMs - Date.now();
    if (delay <= 0) return;
    const timer = setTimeout(() => setClockTick((tick) => tick + 1), delay);
    return () => clearTimeout(timer);
  }, [deadline, nowOverride]);

  // Close the popover on outside click and Escape.
  useEffect(() => {
    if (!open) return;

    const handlePointerDown = (event: MouseEvent | TouchEvent) => {
      if (
        wrapperRef.current &&
        event.target instanceof Node &&
        !wrapperRef.current.contains(event.target)
      ) {
        setOpen(false);
      }
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        setOpen(false);
      }
    };

    document.addEventListener('mousedown', handlePointerDown);
    document.addEventListener('touchstart', handlePointerDown);
    document.addEventListener('keydown', handleKeyDown);

    return () => {
      document.removeEventListener('mousedown', handlePointerDown);
      document.removeEventListener('touchstart', handlePointerDown);
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [open]);

  const toggle = () => setOpen((prev) => !prev);

  return (
    <span
      ref={wrapperRef}
      className={['lifecycle-status-help', className].filter(Boolean).join(' ')}
      data-status={status}
      data-unknown={isUnknown ? 'true' : undefined}
      data-deadline-state={deadlineState}
    >
      <span className="lifecycle-status-help__label">{visibleLabel}</span>
      <button
        type="button"
        className="lifecycle-status-help__trigger"
        aria-label={copy.triggerLabel}
        aria-expanded={open}
        aria-controls={popoverId}
        aria-haspopup="dialog"
        onClick={toggle}
        onMouseEnter={() => setOpen(true)}
        onFocus={() => setOpen(true)}
      >
        <span aria-hidden="true">?</span>
      </button>

      {open && (
        <span
          id={popoverId}
          role="dialog"
          aria-label={copy.popoverTitle}
          className="lifecycle-status-help__popover"
        >
          <span className="lifecycle-status-help__title">{copy.popoverTitle}</span>
          <span className="lifecycle-status-help__section">
            <span className="lifecycle-status-help__section-heading">
              {copy.explanationHeading}
            </span>
            <span className="lifecycle-status-help__section-body">
              {copy.explanation}
            </span>
          </span>
          <span className="lifecycle-status-help__section">
            <span className="lifecycle-status-help__section-heading">
              {copy.nextTransitionHeading}
            </span>
            <span className="lifecycle-status-help__section-body">
              {copy.nextTransition}
            </span>
          </span>
          {policySections.map((section) => (
            <span
              key={section.key}
              className="lifecycle-status-help__section"
              data-policy={section.key}
            >
              <span className="lifecycle-status-help__section-heading">
                {section.heading}
              </span>
              <span className="lifecycle-status-help__section-body">
                {section.body}
              </span>
            </span>
          ))}
          {deadline && deadlineState !== 'none' && (
            <span
              className="lifecycle-status-help__section"
              data-policy="deadline"
              data-deadline-state={deadlineState}
            >
              <span className="lifecycle-status-help__section-heading">
                {copy.deadlineHeading ?? copy.nextTransitionHeading}
              </span>
              <span className="lifecycle-status-help__section-body">
                {copy.deadlineBody ?? deadline}
              </span>
            </span>
          )}
          <span className="lifecycle-status-help__section">
            <span className="lifecycle-status-help__section-heading">
              {copy.sourceHeading}
            </span>
            <span className="lifecycle-status-help__section-body">
              {copy.source}
            </span>
          </span>
        </span>
      )}
    </span>
  );
}

export default LifecycleStatusHelp;