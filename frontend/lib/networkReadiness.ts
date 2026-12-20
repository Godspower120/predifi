import { verifyContractIdentity } from "@/lib/deploymentManifest";

export type NetworkMode = "testnet" | "mainnet-ready" | "read-only";
export interface NetworkReadiness {
  mode: NetworkMode;
  reason: string | null;
}

const PUBLIC_PASSPHRASE = "Public Global Stellar Network ; September 2015";
const TIMEOUT_MS = 10_000;

/** Exact aliases only: an unknown or lookalike network is never enabled. */
export function normalizeNetwork(value: unknown): "TESTNET" | "PUBLIC" | null {
  if (typeof value !== "string") return null;
  switch (value.trim().toUpperCase()) {
    case "TESTNET":
      return "TESTNET";
    case "MAINNET":
    case "PUBLIC":
      return "PUBLIC";
    default:
      return null;
  }
}

export function configuredNetwork(): string {
  return process.env.NEXT_PUBLIC_STELLAR_NETWORK ?? "TESTNET";
}

export const readOnly = (reason: string): NetworkReadiness => ({ mode: "read-only", reason });

export function initialNetworkReadiness(): NetworkReadiness {
  return normalizeNetwork(configuredNetwork()) === "TESTNET"
    ? { mode: "testnet", reason: null }
    : readOnly(
        "Network release checks have not passed. You can browse, but transactions are disabled.",
      );
}

type StellarWallet = {
  getNetwork?: () => Promise<string>;
  getNetworkDetails?: () => Promise<{
    network: string;
    networkPassphrase?: string;
    error?: unknown;
  }>;
  getPublicKey?: () => Promise<string>;
  getAddress?: () => Promise<{ address: string; error?: unknown }>;
};

function wallet(): StellarWallet | undefined {
  if (typeof window === "undefined") return undefined;
  const w = window as Window & { freighterApi?: StellarWallet; freighter?: StellarWallet };
  return w.freighterApi ?? w.freighter;
}

async function bounded<T>(promise: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error("Readiness check timed out")), TIMEOUT_MS);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

async function walletIdentity(api: StellarWallet) {
  const details = await bounded<{ network?: string; networkPassphrase?: string; error?: unknown }>(
    api.getNetworkDetails
      ? api.getNetworkDetails()
      : Promise.resolve(api.getNetwork?.()).then((network) => ({
          network,
          networkPassphrase: undefined,
        })),
  );
  if (details.error != null) throw new Error("Wallet network lookup failed");
  const address = await bounded(
    api.getAddress
      ? api.getAddress().then((result) => {
          if (result.error != null) throw new Error("Wallet account lookup failed");
          return result.address;
        })
      : Promise.resolve(api.getPublicKey?.()),
  );
  if (
    normalizeNetwork(details.network) !== "PUBLIC" ||
    (details.networkPassphrase !== undefined && details.networkPassphrase !== PUBLIC_PASSPHRASE) ||
    typeof address !== "string" ||
    !address.trim()
  )
    throw new Error("Wallet identity unavailable or on the wrong network");
  return address;
}

/**
 * Mainnet is opt-in and fails closed. This verdict is for one attempt only;
 * callers must repeat it before every sign/submit, including retries.
 * The API capability endpoint is a release prerequisite, not a frontend flag.
 */
export async function verifyNetworkReadiness(
  options: {
    address?: string | null;
    isCurrent?: () => boolean;
  } = {},
): Promise<NetworkReadiness> {
  const network = normalizeNetwork(configuredNetwork());
  if (options.isCurrent?.() === false)
    return readOnly("The signing wallet changed. Review the transaction again.");
  if (network === "TESTNET") return { mode: "testnet", reason: null };
  if (network !== "PUBLIC")
    return readOnly("This network is unsupported. Use Stellar Testnet to submit transactions.");
  if (process.env.NEXT_PUBLIC_MAINNET_ENABLED !== "true")
    return readOnly("Mainnet transactions have not been released. Browsing is read-only.");

  const contractId = process.env.NEXT_PUBLIC_CONTRACT_ID;
  if (!contractId?.trim()) return readOnly("The mainnet contract is not configured.");
  const api = wallet();
  if (!api) return readOnly("Connect a Stellar wallet on mainnet to complete the release checks.");

  try {
    const address = await walletIdentity(api);
    if (options.address != null && address !== options.address)
      return readOnly("The active signing wallet changed. Review the transaction again.");
    const identity = await bounded(verifyContractIdentity());
    if (identity) return readOnly(identity.message);

    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), TIMEOUT_MS);
    let capability: Record<string, unknown>;
    try {
      const base = process.env.NEXT_PUBLIC_API_BASE_URL ?? "http://localhost:3000";
      const response = await bounded(
        fetch(`${base.replace(/\/$/, "")}/api/v1/readiness`, {
          cache: "no-store",
          signal: controller.signal,
          headers: { Accept: "application/json" },
        }),
      );
      if (!response.ok) return readOnly("The API has not passed the mainnet compatibility gate.");
      capability = await bounded(response.json());
    } finally {
      clearTimeout(timer);
      controller.abort();
    }
    if (
      !capability ||
      capability.schemaVersion !== 1 ||
      capability.apiVersion !== "1" ||
      capability.network !== "PUBLIC" ||
      capability.contractId !== contractId ||
      capability.mutationsEnabled !== true
    ) {
      return readOnly("The API release is incompatible with this mainnet deployment.");
    }
    // Re-read after all remote checks. A network/account/provider transition
    // during validation cannot authorize the old transaction.
    const currentAddress = await walletIdentity(api);
    if (wallet() !== api || currentAddress !== address || options.isCurrent?.() === false) {
      return readOnly(
        "The signing wallet changed during validation. Review the transaction again.",
      );
    }
    return { mode: "mainnet-ready", reason: null };
  } catch {
    return readOnly(
      "Mainnet readiness could not be verified. Check the wallet, deployment manifest, and API, then retry.",
    );
  }
}
