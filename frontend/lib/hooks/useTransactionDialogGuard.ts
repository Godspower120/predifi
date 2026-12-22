"use client";

/**
 * useTransactionDialogGuard — issue #456
 *
 * Focus trap, orientation resilience, and safe-dismissal guard for mobile
 * transaction confirmation dialogs.
 *
 * Problem: on mobile, the browser chrome (address bar, soft keyboard) shrinks
 * the viewport when the user scrolls or types. If a confirmation dialog is
 * open during those changes, its primary action button can scroll off-screen,
 * leaving the user unable to confirm or cancel without dismissing the dialog
 * unsafely.
 *
 * This hook:
 * 1. Traps focus inside the dialog element so Tab/Shift-Tab never reach
 *    controls behind the overlay.
 * 2. Prevents Escape from closing the dialog while a transaction is in
 *    flight (`isInFlight`), because closing mid-submit would leave an
 *    ambiguous state.
 * 3. Listens to `visualViewport` resize events (triggered by browser-chrome
 *    changes and orientation changes) and returns `viewportHeight` so the
 *    dialog can recalculate its max-height and keep the primary action
 *    button on-screen.
 */

import { useCallback, useEffect, useRef, useState } from "react";

/**
 * Test-only hooks (issue #479) for asserting accessibility behavior across
 * transaction recovery states. These are inert in production unless a test
 * registers a listener.
 */
export type TransactionDialogGuardEvent =
  | { type: "focus-trap"; direction: "forward" | "backward" }
  | { type: "escape-blocked" }
  | { type: "dismiss-blocked" }
  | { type: "dismissed" }
  | { type: "focus-restored" };

type GuardEventListener = (event: TransactionDialogGuardEvent) => void;
const guardListeners = new Set<GuardEventListener>();

/** @internal Test helper: subscribe to guard lifecycle events. */
export function subscribeTransactionDialogGuardEvents(
  listener: GuardEventListener,
): () => void {
  guardListeners.add(listener);
  return () => {
    guardListeners.delete(listener);
  };
}

function emitGuardEvent(event: TransactionDialogGuardEvent): void {
  guardListeners.forEach((listener) => listener(event));
}

export interface UseTransactionDialogGuardOptions {
  /** Whether the dialog is currently open. */
  isOpen: boolean;
  /**
   * Whether a transaction is currently in flight (submitted but not yet
   * confirmed or failed). When `true`, Escape is blocked and the backdrop
   * dismiss is suppressed.
   */
  isInFlight: boolean;
  /**
   * Called when the user confirms the action (e.g. clicks the primary
   * button). The hook does not invoke this directly; it is passed through
   * so callers have one place to wire up the guard.
   */
  onConfirm?: () => void;
  /**
   * Called when the dialog is dismissed safely (not mid-flight). Will not
   * be called while `isInFlight` is true.
   */
  onDismiss?: () => void;
}

export interface UseTransactionDialogGuardResult {
  /** Ref to attach to the dialog root element for focus-trap registration. */
  dialogRef: React.RefObject<HTMLDivElement | null>;
  /**
   * Current visual viewport height in CSS pixels. The dialog should use
   * this as its `max-height` so it adapts to browser-chrome changes on
   * mobile, keeping the action button reachable at all times.
   */
  viewportHeight: number;
  /**
   * Whether the current orientation is landscape. The dialog can use this
   * to adjust its layout (e.g. switch from column to row on wide/short
   * viewports so the action button remains visible without scrolling).
   */
  isLandscape: boolean;
  /**
   * Safe dismiss: does nothing when `isInFlight` is true so a transaction
   * in progress is never accidentally abandoned via backdrop tap.
   */
  safeDismiss: () => void;
}

/** All focusable element selectors, ordered for natural tab flow. */
const FOCUSABLE =
  'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE));
}

export function useTransactionDialogGuard({
  isOpen,
  isInFlight,
  onDismiss,
}: UseTransactionDialogGuardOptions): UseTransactionDialogGuardResult {
  const dialogRef = useRef<HTMLDivElement | null>(null);

  const getViewportHeight = () =>
    typeof window !== "undefined"
      ? (window.visualViewport?.height ?? window.innerHeight)
      : 800;

  const getIsLandscape = () =>
    typeof window !== "undefined" ? window.innerWidth > window.innerHeight : false;

  const [viewportHeight, setViewportHeight] = useState<number>(getViewportHeight);
  const [isLandscape, setIsLandscape] = useState<boolean>(getIsLandscape);

  // Track the element that had focus before the dialog opened so we can
  // restore it on close (WCAG 2.4.3 — consistent navigation).
  const previousFocusRef = useRef<Element | null>(null);

  // ── Focus trap ────────────────────────────────────────────────────────────
  useEffect(() => {
    if (!isOpen) return;

    previousFocusRef.current = document.activeElement;

    // Move focus into the dialog on open.
    const container = dialogRef.current;
    if (container) {
      const first = getFocusableElements(container)[0];
      (first ?? container).focus();
    }

    function handleKeyDown(event: KeyboardEvent) {
      // Block Escape while a transaction is in flight.
      if (event.key === "Escape") {
        event.preventDefault();
        if (!isInFlight) {
          emitGuardEvent({ type: "dismissed" });
          onDismiss?.();
        } else {
          emitGuardEvent({ type: "escape-blocked" });
        }
        return;
      }

      if (event.key !== "Tab" || !dialogRef.current) return;

      const focusable = getFocusableElements(dialogRef.current);
      if (focusable.length === 0) {
        event.preventDefault();
        return;
      }

      const first = focusable[0];
      const last = focusable[focusable.length - 1];

      if (event.shiftKey) {
        if (document.activeElement === first) {
          event.preventDefault();
          emitGuardEvent({ type: "focus-trap", direction: "backward" });
          last.focus();
        }
      } else {
        if (document.activeElement === last) {
          event.preventDefault();
          emitGuardEvent({ type: "focus-trap", direction: "forward" });
          first.focus();
        }
      }
    }

    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("keydown", handleKeyDown);
      // Restore focus to the trigger element when the dialog closes.
      if (previousFocusRef.current instanceof HTMLElement) {
        previousFocusRef.current.focus();
        emitGuardEvent({ type: "focus-restored" });
      }
    };
  }, [isOpen, isInFlight, onDismiss]);

  // ── Viewport resize (browser chrome + orientation) ────────────────────────
  useEffect(() => {
    if (!isOpen) return;

    function update() {
      setViewportHeight(getViewportHeight());
      setIsLandscape(getIsLandscape());
    }

    // visualViewport fires more reliably than resize on mobile browsers when
    // the soft keyboard or address bar shrinks the usable area.
    const vv = window.visualViewport;
    if (vv) {
      vv.addEventListener("resize", update);
      vv.addEventListener("scroll", update);
    } else {
      window.addEventListener("resize", update);
    }

    // Also listen to the screen-orientation API for orientation changes.
    screen.orientation?.addEventListener("change", update);

    update();

    return () => {
      if (vv) {
        vv.removeEventListener("resize", update);
        vv.removeEventListener("scroll", update);
      } else {
        window.removeEventListener("resize", update);
      }
      screen.orientation?.removeEventListener("change", update);
    };
  }, [isOpen]);

  const safeDismiss = useCallback(() => {
    if (isInFlight) {
      emitGuardEvent({ type: "dismiss-blocked" });
      return;
    }
    emitGuardEvent({ type: "dismissed" });
    onDismiss?.();
  }, [isInFlight, onDismiss]);

  return { dialogRef, viewportHeight, isLandscape, safeDismiss };
}
