# Soroban wallet network-matrix E2E

The same wallet-to-market journeys can run on `local` (the default) or
`testnet`, selected with `WALLET_NETWORK`. No mainnet profile exists. The
legacy `test:local` command remains available; both entry points use the
selected profile, defaulting to local when the variable is unset.

| Profile | RPC | Funding | Execution |
| --- | --- | --- | --- |
| `local` | `http://localhost:8000/rpc` | Private Friendbot | Automatic PR/push job |
| `testnet` | `https://soroban-testnet.stellar.org` | Public testnet Friendbot | Explicit manual workflow opt-in |

Run the safety tests without installing any dependencies:

```bash
npm --prefix e2e/wallet run test:safety
```

After installing the tools described below, run one wallet signer profile on
both networks (POSIX shell):

```bash
for network in local testnet; do
  WALLET_NETWORK="$network" WALLET_PROFILE=chrome-desktop \
    WALLET_RESULTS_DIR="artifacts/wallet-$network" \
    npm --prefix e2e/wallet run test:network || exit 1
done
```

In GitHub Actions, select **Soroban Wallet E2E → Run workflow** and enable
`include_testnet` to run independent local/testnet matrix jobs. PRs and pushes
run local only, avoiding public-ledger writes for routine validation. The
dependency-free safety job must pass before either network job starts. Each
network job uploads JSON with network, profile, flow status, and submitted
transaction hashes/ledgers, even on failure. No CLI identity directory is
uploaded. Matrix jobs use one signer profile because the existing browser
labels exercise the same SDK signer callback, not separate browser engines.
Unset `WALLET_PROFILE` locally to retain the full existing label matrix.

## Isolation and write boundary

Only the two fixed profiles are accepted; arbitrary endpoint, passphrase,
contract, and signer overrides are not supported. `getNetwork` must report the
selected profile's exact passphrase before funding or deployment. Every SDK
transaction and CLI network uses that same non-mainnet passphrase. Inherited
`STELLAR_*` and `SOROBAN_*` environment defaults are removed from subprocesses.
Each journey creates a fresh CLI configuration directory and admin identity,
plus an in-memory wallet; it deletes the directory in `finally`, including on
failure. CI references no repository wallet secrets. Do not add production
keys to this workflow. Public testnet fixtures persist until network reset;
their keys are discarded, so reruns always deploy fresh fixtures.

The changed boundary is the E2E runner's RPC/CLI configuration only. It uses
the existing contract ABI and creates isolated contracts; no application API,
database migration, production deployment, or compatibility change is needed.
Wrong/malformed network identities, unavailable RPC/Friendbot, deployment
limits, contract errors, and failed journeys fail the run; none are converted
to a passing skip. Claim scenarios allow extra time for testnet ledgers.

**Validation limit:** the existing local fixture uses unlimited resource
limits, and the core WASM has previously exceeded public-network limits (see
below). The testnet profile deliberately uses real network limits and may
fail deployment until the contract fits. A green safety/local run does not
prove testnet compatibility. Review the actual testnet job before claiming
that journey passed. This profile does not relax limits or substitute a mock
contract on testnet.

## Local fixture

This test runs against a private Stellar Quickstart ledger in `--local` mode.
It uses the repository's `stellar` Docker Compose service with an E2E-only
override that gives it a separate project and volume. RPC is at
`http://localhost:8000/rpc`, local Friendbot at
`http://localhost:8000/friendbot`, and the local passphrase
`Standalone Network ; February 2017`. The default profile never uses public testnet.

The override sets Quickstart's `--limits unlimited` for this private fixture.
The current PrediFi core contract builds to about 204,000 WASM bytes, above
the documented 128 KiB public-network contract limit. This local E2E checks
wallet flow behavior; it does not prove the current contract can be deployed
under public-network resource limits.

## Run from a clean checkout

On Linux or macOS, install Node.js 22, Docker Engine with Compose v2, Rust
with the `wasm32v1-none` target, and Stellar CLI 28.1.0. Docker must be
running and port 8000 must be free. The dedicated GitHub Actions job installs
these tools on an Ubuntu runner. Then run from the repository root:

```bash
npm ci --prefix e2e/wallet --ignore-scripts --no-audit
npm --prefix e2e/wallet run test:local
```

The test command starts only the isolated `stellar` service, waits for RPC
health, and verifies the local network passphrase. It builds the two project
contracts, deploys them with Stellar CLI, deploys the native asset contract if
needed, initializes access control and PrediFi, whitelists XLM, and creates a
fresh two-outcome pool. It generates a temporary admin CLI identity and an
in-memory prediction wallet, then funds both through **local** Friendbot.
The admin configuration is deleted after the test. No private key is committed
or printed. Repeated runs create fresh accounts and contracts; the E2E Compose
volume can remain in place. Port 8000 must be free, so stop any other local
Stellar service before starting the test.

The scripted flow checks:

1. A rejected signer callback prevents submission and leaves pool stakes at zero.
2. A valid transaction is built, prepared through RPC simulation, signed with
   an ephemeral key, submitted, confirmed as `SUCCESS` in a ledger, and shown
   to increase outcome 0 stake by 10,000,000 stroops. The test prints the
   confirmed transaction hash and ledger number.
3. An invalid outcome (`2` for a two-outcome pool) produces contract error
   `InvalidOutcome` (code 25) during real RPC simulation, with no submission
   or state change.
4. An injected RPC response that never confirms produces a bounded timeout
   error. This last check is a mocked confirmation boundary, not a ledger test.

The test calls a signer callback representing wallet approval or rejection.
It does **not** drive the Freighter browser extension. The current frontend has
wallet connection handling but no prediction transaction builder or Freighter
`signTransaction` adapter to invoke from this test.

## Run without local Docker

Open a pull request targeting `main` or `develop`, then inspect **Soroban Wallet
E2E** in its checks. Push runs are limited to `main` and `develop`. GitHub requires a
workflow file on the fork's default branch before its manual **Run workflow**
button works. After the workflow reaches your fork's default branch, you can also
select the issue branch with **Run workflow**. The hosted Ubuntu runner starts
the same Compose service and invokes the same
`npm --prefix e2e/wallet run test:local` command. The workflow also runs on
pull requests to `main` that touch the contract, Compose fixture, E2E test, or
workflow. No local Docker installation is needed to use the hosted run.

The Actions test step shows the four scenario results and the confirmed
transaction hash. A passing job is the on-ledger proof; syntax checks on a
machine without Docker are not. The job summary reports pass or fail. If the
run fails, inspect the first failing step and the scenario in its test output.
For an RPC startup failure, check `docker compose ps stellar` in the final
diagnostic step. For build failures, check the Stellar CLI and Rust versions
printed by the tooling step. The job stops the local service afterward.
