# Reproducible Development-Container Profile

This guide defines the reproducible Dev Container profile (`.devcontainer/devcontainer.json`) for developing PrediFi across VS Code Dev Containers, GitHub Codespaces, and DevPod without host toolchain drift.

## Scoped Behavior

- **Pinned Base Toolchain:** Provisions Rust (`bookworm` image with `wasm32v1-none` and `wasm32-unknown-unknown` targets), Node.js 20 LTS, PostgreSQL client utilities, and Docker-outside-of-Docker so `./scripts/dev.sh up` and `docker compose up` work identically to a native workstation.
- **Deterministic Port Mapping:** Automatically forwards and labels ports `3000` (Axum API), `3001` (Next.js frontend), `5432` (PostgreSQL), `6379` (Redis), and `8000` (Stellar standalone Horizon/Soroban RPC), matching [local-development.md](./local-development.md).
- **Non-Root Execution:** Runs under the `vscode` user and bootstraps `.env` from `.env.example` only when `.env` is absent so local overrides are never clobbered.

## Failure Handling

| Failure Mode | Detection | Recovery Procedure |
| :--- | :--- | :--- |
| Host Docker socket unavailable | `docker info` fails inside container | Start Docker Desktop / Docker Engine on the host and run **Dev Containers: Rebuild Container**; if no Docker engine is available, run isolated CI workflows on a GitHub-hosted runner. |
| Port collision on `3000`/`3001`/`5432`/`6379`/`8000` | Compose startup exits with `address already in use` | Set `FRONTEND_PORT`, `BACKEND_PORT`, `POSTGRES_PORT`, `REDIS_PORT`, or `STELLAR_PORT` in `.env` before running `./scripts/dev.sh up`. |
| Interrupted `postCreateCommand` target install | `rustup target list --installed` omits `wasm32v1-none` | Re-run `rustup target add wasm32v1-none wasm32-unknown-unknown` inside the container terminal. |

## Compatibility Requirements

- **Supported Hosts:** Linux (`x86_64`, `aarch64`), macOS (Apple Silicon & Intel via Docker Desktop / OrbStack), Windows 11 WSL2, and GitHub Codespaces (`4-core` / `8 GB RAM` minimum recommended for concurrent Rust + Next.js builds).
- **Coexistence with Native Setup:** The profile is strictly additive—developers running native toolchains or direct `docker compose up` on the host remain unaffected.
