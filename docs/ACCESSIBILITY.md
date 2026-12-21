# Accessibility (WCAG 2.1 AA)

Covers [#1389](https://github.com/Web3Novalabs/predifi/issues/1389).

Target: **WCAG 2.1 Level AA**. This page records what the audit changed, the
primitives now available, and the checklist to apply when building new UI.

## Primitives

All exported from `@/components/ui`.

| Primitive | Use it for |
| --- | --- |
| `<SkipLink />` | Bypassing the nav. Rendered first in `app/layout.tsx`, so it is the first tab stop; visible only on focus. Targets `#main-content`. |
| `<VisuallyHidden>` | Context that sighted users get from layout or icons — icon-only button labels, table column meanings. Pass `focusable` to reveal on focus. |
| `<LiveRegionProvider> / useAnnounce()` | Announcing changes that do not move focus: prediction placed, claim confirmed, odds updated. Wraps the app in `layout.tsx`. |
| `<SkeletonScreen>` | Loading placeholders. Owns the single `role="status"` announcement so the individual bars stay `aria-hidden`. |

```tsx
const announce = useAnnounce();

await placePrediction(input);
announce("Prediction placed: 50 XLM on Yes");   // polite (default)
announce("Transaction failed", "assertive");     // interrupts
```

## Transaction and validation announcements

The wallet, submission, confirmation, and form-validation flows convey their
state through live regions so screen-reader users do not have to inspect
visual status changes.

- **Wallet connection** — connecting, connected, disconnected, and failure
outcomes go through `useAnnounce()`. Connection failures use the assertive
politeness so they interrupt rather than wait behind other queued messages.
- **Submission and confirmation** — pending → submitted → confirmed/failed transitions
are announced once per state change. The pending and confirming states are
polite; terminal failures are assertive.
- **Polling deduplication** — polling updates (odds, balance, confirmation
polls) must not re-announce the same message on every tick. Announce only when the
displayed value or status actually changes, and dedupe identical consecutive
messages in the live region.
- `aria-busy="true"` is on the region that owns the pending state and is
cleared when the region settles, so assistive technology knows the update is
still in flight.

## Form validation

- Every input has a programmatic `<label>`.
- Error messages are rendered in a live region and linked to the input via
`aria-describedby`; the input sets `aria-invalid="true"` while the error is present.
- On submit failure, focus is moved to the first invalid field (or to the error
summary) and the error is announced. Focus is preserved on the field the user
was editing rather than being blurted to the top of the page.

## Testing announcements

Tests query by accessible role and accessible name rather than by internal
selectors:

- **Status announcements** — query the live region with `getByRole("status")`
or `getByRole("alert")` and assert on its text content after the state change.
- **Polling dedup** — advance timers through several polling ticks with an
unchanged value and assert the live region text does not change.
- **Form error association** — query the input by its accessible name, assert
`aria-invalid="true"`, and confirm the error text is resolved through
`aria-describedby`.
- **Focus preservation** — assert document.activeElement is the expected field
or the error summary after a failed submit.

## Automated journey tests

Component-level tests cannot see route transitions, dialog focus loss, or
wallet-state announcements, so the suite in
`frontend/tests/accessibility/journeys/` drives whole flows. Each journey runs
twice: once with axe enabled and once keyboard-only.

### Covered journeys

| Journey | Route | What is exercised |
| --- | --- | --- |
| Market creation | `/markets/new` | Form labels, validation errors, step navigation, submit confirmation |
| Trade confirmation | `/markets/[id]` → confirm dialog | Dialog open/close, focus trap, pending → confirmed announcement |
| Claim | `/dashboard` → claim dialog | Wallet connect, claim submission, success/failure announcement |
| Settings | `/settings` | Toggles, save confirmation, wallet disconnect announcement |
| Transaction recovery | `/markets/[id]` and `/dashboard` | Wallet and claim errors, retry/dismiss, focus and keyboard completion |

### Transaction recovery states (#479)

The recovery journey covers the error paths of the wallet and claim flows so
that a failure is as accessible as a success. Each recovery state is exercised
in both the axe and keyboard-only passes:

- **Focus** — when a wallet or claim error appears, focus moves to the error
  summary (or stays on the control that failed) rather than jumping to the top
  of the page. Dismissing the error or retrying restores focus to the element
  that triggered the action, captured before the attempt rather than looked up
  by selector.
- **Announcements** — wallet rejection, network failure, insufficient balance,
  and claim failure are announced through `useAnnounce()` with assertive
  politeness. Retry attempts announce the pending state politely and the
  terminal outcome once per state change; repeated polling ticks with an
  unchanged error do not re-announce.
- **Dismissal** — the error banner/dialog is dismissible with Escape and with
  its close button, is reachable by keyboard, and returns focus to the trigger.
  A dismissed error is removed from the live region so it is not re-read.
- **Keyboard completion** — the whole recovery path (trigger error → read
  announcement → retry or dismiss → complete the claim) is operable with
  `Tab` / `Shift+Tab` / `Enter` / `Space` / `Escape` only, with no pointer
  events.

### Critical-violation failure policy

The journey suite fails the run on any axe violation of WCAG 2.1 A/AA rules in
any recovery state, not just the happy path. Violations are treated as
critical: a recovery-state violation blocks the PR rather than being logged as
a warning. The only permitted exclusions are the narrowly scoped ones listed
under [Exclusions](#exclusions); adding a new exclusion for a recovery state
requires justification in the PR that introduces it.
=======

### axe checks

Every journey runs `axe.run()` on the rendered document after each meaningful
state change (initial render, dialog open, validation error, success state) and
fails on any violation of WCAG 2.1 A/AA rules. Route transitions are awaited
before the scan so the new page, not the outgoing one, is audited.

### Keyboard-only journeys

The keyboard pass uses `userEvent.tab()` / `{Enter}` / `{Escape}` only — no
`click()` — and asserts:

- **Focus restoration** — after a dialog closes (confirm, claim, or settings
  save), `document.activeElement` is the element that opened it. After a failed
  form submit, focus lands on the first invalid field. Assertions compare
  against the element captured before the dialog opened, not a selector.
- **Live-region announcements** — after each state change the test reads the
  live region (`getByRole("status")` / `getByRole("alert")`) and asserts the
  expected message. Polling ticks with an unchanged value assert the text is
  unchanged.
- **Reachability** — the skip link is the first tab stop, and every control in
  the journey is reachable and operable without a pointer.

### Deterministic wallet mocks

Wallet state is mocked through `frontend/tests/accessibility/mocks/wallet.ts`,
which replaces the wallet provider with a scripted fake:

- Connection resolves or rejects on a fixed promise, with no network or
  extension dependency.
- Balances, chain, and account are fixed fixtures, so announcements and
  rendered values are stable across runs.
- Timers are faked (`vi.useFakeTimers()`), so polling and confirmation
  transitions advance deterministically instead of waiting on real time.

The same mocks are used locally and in CI, so a passing run is reproducible.

### Exclusions

Exclusions are narrowly scoped and each carries a comment naming the rule and
the reason:

- **Third-party wallet iframe** — the injected wallet UI is outside our DOM
  control; axe is configured to skip that subtree only.
- **Colour-contrast on decorative gradients** — the hero gradient behind
  marketing copy is excluded from the contrast rule; the text on top is still
  checked.

No other rules are disabled. New exclusions must be justified in the PR that
adds them.

## Creator bonds (issue #413)

Creator bonds are refundable deposits posted when a market is created and
returned or forfeited based on objectively verifiable lifecycle outcomes
(abandoned or invalid markets). Bond UI must not rely on colour, hover, or
timing alone to convey status.

### Announcements

- **Bond status** — pending, locked, refundable, refunded, forfeited, and
  disputed states are announced once per state change via `useAnnounce()`.
  Pending/locked transitions are polite; forfeiture and dispute outcomes are
  assertive.
- **Refund and forfeit outcomes** — announce the outcome and the amount
  (e.g. `"Bond refunded: 100 XLM"`, `"Bond forfeited: 100 XLM"`). Never
  announce a bare status word; include the market and amount so the message is
  meaningful out of context.
- **Appeals** — opening the appeal dialog, submitting an appeal, and the
  appeal decision (upheld / overturned) are each announced once. The appeal
  window countdown must not re-announce on every tick; announce only when the
  remaining time crosses a meaningful threshold (e.g. 24h, 1h, expired).
- **Polling dedup** — bond status polling follows the same dedup rule as odds
  and confirmation polling: identical consecutive messages are suppressed.

### Keyboard and focus

- Bond status badges are text + icon, never colour-only, and expose their
  state through accessible text (not just a tooltip).
- The appeal flow is fully operable by keyboard: open the dialog from the bond
  panel, move through the reason field and submit button, close on Escape, and
  restore focus to the element that opened the dialog.
- After a refund/forfeit/appeal outcome, focus stays where the user was (or
  moves to the outcome summary) rather than jumping to the top of the page.
- Disabled bond actions (e.g. appeal after the window closes) remain focusable
  and explain why they are unavailable via `aria-describedby`.

### Checklist additions

**Creator bonds (#413)**
- [ ] Bond status is conveyed with text and an icon, not colour alone.
- [ ] Pending, locked, refundable, refunded, forfeited, and disputed states are announced once per change via `useAnnounce()`.
- [ ] Refund/forfeit announcements include the market and amount.
- [ ] Appeal dialog traps focus, closes on Escape, and restores focus to its trigger.
- [ ] Appeal window countdown does not re-announce on every polling tick.
- [ ] Unavailable bond actions are focusable and explain why via `aria-describedby`.

### Validation evidence for bond UI

PRs that add or change bond-related UI must include:

- Journey coverage under `frontend/tests/accessibility/journeys/` for the bond
  panel and appeal flow, run in both the axe and keyboard-only passes.
- Assertions on the live region text for each bond state transition and for
  refund/forfeit/appeal outcomes.
- A polling-dedup assertion proving the appeal countdown does not re-announce
  on unchanged ticks.
- Focus-restoration assertion for the appeal dialog.
- The `pnpm lint` and `pnpm test -- accessibility` output pasted into the PR.

## What the audit changed

- **Bypass blocks (2.4.1)** — added `<SkipLink />` to the root layout and
`id="main-content"` + `tabIndex={-1}` to the `<main>` landmark on the home,
about, settings, and waitlist pages.
- **Status messages (4.1.3)** — added polite and assertive live regions so
prediction and claim outcomes are announced without stealing focus. Wallet
connection, transaction submission/confirmation, and form validation now follow
the same pattern.
- **Loading states (4.1.3, 1.3.1)** — skeletons announce once via
`role="status"` + `aria-busy` instead of exposing dozens of empty nodes.
- **Motion (2.3.3)** — skeleton pulse and shimmer are behind Tailwind's
`motion-safe:` prefix, so `prefers-reduced-motion: reduce` stops them.

## Checklist for new UI

**Keyboard (2.1.1, 2.4.3, 2.4.7)**
- [ ] Every interactive element is reachable and operable with Tab / Shift+Tab / Enter / Space.
- [ ] Tab order follows visual order; nothing is a keyboard trap.
- [ ] Focus is always visible — never remove the ring without replacing it (`focus-visible:ring-2`).
- [ ] Modals trap focus while open, close on Escape, and restore focus to the trigger.
- [ ] Custom controls built on `<div>` need `role`, `tabIndex={0}`, and Enter/Space handlers. Prefer a real `<button>`.

**Names and structure (1.3.1, 2.4.6, 4.1.2)**
- [ ] Icon-only buttons have `aria-label` or a `<VisuallyHidden>` child.
- [ ] Headings descend without skipping levels; one `<h1>` per page.
- [ ] Landmarks in place: `<header>`, `<nav>`, `<main id="main-content">`, `<footer>`.
- [ ] Form inputs have an associated `<label>`; errors use `aria-describedby` and `aria-invalid`.
- [ ] Data tables use `<th scope="col">` / `<th scope="row">`.

**Dynamic content (4.1.3)**
- [ ] Async results are announced via `useAnnounce()`.
- [ ] Wallet connection, request submission, and confirmation states are announced once per change.
- [ ] Polling updates are deduplicated and only announce when the value changes.
- [ ] Loading regions set `aria-busy="true"`; placeholders are `aria-hidden`.
- [ ] Toasts render inside a live region.

**Colour and contrast (1.4.3, 1.4.11, 1.4.1)**
- [ ] Text contrast ≥ 4.5:1 (≥ 3:1 for text ≥ 24px or ≥ 19px bold).
- [ ] UI component and focus-indicator contrast ≥ 3:1.
- [ ] Colour is never the only signal — pair win/loss and up/down with an icon or text.

**Content and motion (1.4.4, 1.4.10, 2.3.3, 1.1.1)**
- [ ] Layout survives 200% zoom and a 320px viewport without horizontal scroll.
- [ ] Animation respects `prefers-reduced-motion` (`motion-safe:` / `motion-reduce:`).
- [ ] Images have alt`; decorative images use `alt=""`.

## Verifying

```bash
cd frontend && pnpm lint
cd frontend && pnpm test -- accessibility
```

eslint-config-next includes jsx-a11y rules and catches missing alt text,
invalid ARIA attributes, and non-interactive elements with handlers. The
accessibility test suite queries by role and accessible name to cover status
announcements, polling dedup, form error associations, and focus preservation.
The journey suite (`pnpm test -- accessibility/journeys`) runs the axe and
keyboard-only passes over market creation, trade confirmation, claim,
settings, and transaction recovery in CI with the deterministic wallet mocks
described above. To validate the recovery coverage on its own:

```bash
cd frontend && pnpm test -- accessibility/journeys/recovery
```

The run fails on any critical axe violation in a recovery state, so a green
run is the reproducible evidence to paste into the PR.
=======

Manual passes worth doing before shipping a flow:

1. Unplug the mouse. Complete the flow with the keyboard alone.
2. Run VoiceOver (`Cmd+F5` on macOS) through pool details and the prediction
   flow — every control should announce a name, a role, and its state. Connect a
   wallet and submit a prediction to hear the connection, submission, and
confirmation announcements.
3. Run Lighthouse or axe DevTools on `/`, `/dashboard`, and a pool detail page.
4. Zoom to 200% and check nothing is clipped or overlapping.

Automated tooling catches roughly a third of WCAG issues; the keyboard and
screen-reader passes are what find the rest.
