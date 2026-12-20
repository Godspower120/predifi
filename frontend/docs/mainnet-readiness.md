# Gated mainnet readiness

The default remains Stellar Testnet. Mainnet (`PUBLIC` or `MAINNET`, case
insensitive) starts read-only. Futurenet, custom networks, empty values, and
unknown network names stay read-only even when the mainnet flag is enabled.
The banner distinguishes browsing from permission to transact; it offers a
manual recheck and refreshes on window focus and every 30 seconds.

## Release boundaries

No contract storage migration or live deployment is part of this frontend
change. The existing Ethereum network-switch UI is a legacy testnet-path
placeholder: an Ethereum chain ID is **never** proof of Stellar mainnet readiness.
Non-economic API features (profiles, discussions, watchlists) are unchanged.

Mainnet submission requires all of the following on every attempt:

1. `NEXT_PUBLIC_MAINNET_ENABLED=true` and a nonempty `NEXT_PUBLIC_CONTRACT_ID`.
2. The existing version-1 deployment manifest matches the configured contract
   and network. Its deployment timestamp must be within the last 24 hours,
   never in the future. Missing, malformed, mismatched, or stale manifests deny
   submission. Refresh the manifest only after verifying the deployment.
3. The configured API reports the exact compatibility contract below.
4. The connected Stellar wallet reports `PUBLIC`/`MAINNET` and an account via
   the existing Freighter bridge's `getNetworkDetails`/`getNetwork` and
   `getAddress`/`getPublicKey`. If a network passphrase is supplied, it must
   equal the Stellar public-network passphrase. The requested transaction
   source must match that account.

## API prerequisite (version 1)

The backend/release operator must implement `GET /api/v1/readiness` at
`NEXT_PUBLIC_API_BASE_URL` **before enabling mainnet**. This PR defines the
frontend consumer; it does not add or claim an existing backend implementation.
A missing endpoint keeps mainnet disabled. Serve fresh, deployment-derived
evidence with `Cache-Control: no-store`; do not serve a static success fixture.

```json
{
  "schemaVersion": 1,
  "apiVersion": "1",
  "network": "PUBLIC",
  "contractId": "<the exact deployed contract ID>",
  "mutationsEnabled": true
}
```

`apiVersion: "1"` means the existing `/api/v1` contract is supported. Unknown
versions, missing fields, wrong network/contract, disabled mutations, HTTP
errors, malformed JSON, timeouts, and wallet failures all deny submission.
The API must also enforce its own authorization and network policy; a browser
gate is not a substitute for backend checks.

## Wallet prerequisite

The repository's existing `useWalletConnection` consumes a
`window.freighterApi`/`window.freighter` bridge. This gate uses that same boundary.
Installing an extension alone does **not** establish that a page has an SDK
bridge; the current app does not bundle the Freighter SDK. A release must wire
and verify the supported SDK bridge before enabling mainnet. Without it this
gate remains read-only. Tests exercise deterministic bridge fixtures; they do
not claim a real extension connection or a live signing test. See the
[Freighter installation documentation](https://github.com/stellar/freighter-developer-docs/blob/main/extension/installation.md)
for the distinction between bundled SDK imports and the script-provided global.
Do not add an unreviewed CDN script just to turn the gate green.

## Operator rollout and rollback

Keep `NEXT_PUBLIC_MAINNET_ENABLED=false` until the reviewed contract manifest,
API capability endpoint, wallet bridge, API URL, and Stellar Horizon/RPC
configuration all refer to the intended public deployment. These public
variables contain no secrets and are baked into the Next.js build. Rebuild when
changing them. Test with mocks first; this change neither deploys nor signs
live transactions. An operator can disable the API capability's
`mutationsEnabled` value; the next submission rechecks it. Also rebuild with the
mainnet flag off to persist the disabled release state in the UI.

`runTransactionWithSequenceRecovery` enforces the gate before entry to **every**
submit callback, including automatic and confirmed retries. Passing an enabled
UI flag cannot override it. `useStellarTransaction` supplies a generation check
that invalidates readiness after wallet/account/network transitions, including
switching away and back. The wallet is queried before and after asynchronous
release checks. This runner does not control awaits inside a caller-supplied
submit callback: adapters must bind the transaction's network passphrase and
source and revalidate wallet state immediately before signing/broadcast. The
wallet and backend must enforce these values at the final write boundary.

`checkNetworkBeforeSubmit` also evaluates readiness for the existing example
flow. Neither a prior ready result nor a successful switch prompt authorizes a
later transaction. A failed release check never invokes the submit callback.

## Reproducible validation

From `frontend`, run:

```sh
pnpm test -- --runInBand __tests__/networkReadiness.test.ts __tests__/NetworkReadinessBanner.test.tsx __tests__/useStellarReadiness.test.tsx
```

The tests use deterministic wallet and API fixtures, including release denial,
manifest/API mismatch, expired evidence, network/account/provider transitions,
timeouts, and direct submission/retry enforcement. They make no live requests.

![Read-only network banner](mainnet-readiness.png)

This is an isolated render of the actual banner component with utility-equivalent
styles, not a full-application screenshot. The upstream application currently
has unrelated syntax/dependency blockers; the hook test explicitly mocks its
missing `lib/tradePreview` import to isolate readiness behavior. Jest prefers
the real module if restored, otherwise resolves a test-only fallback that
throws unless explicitly mocked. It supplies no production preview behavior.
