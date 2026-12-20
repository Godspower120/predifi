import {
  initialNetworkReadiness,
  normalizeNetwork,
  verifyNetworkReadiness,
} from "@/lib/networkReadiness";
import {
  runTransactionWithSequenceRecovery,
  TransactionSubmitError,
} from "@/lib/stellarTransaction";

const ADDRESS = "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF";
const CONTRACT = "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABSC4";
const originalEnv = { ...process.env };
const originalFetch = global.fetch;
const walletWindow = window as Window & { freighterApi?: any; freighter?: any };
let manifest: Record<string, unknown>;
let capability: Record<string, unknown>;
let walletNetwork: string;
let walletAddress: string;

beforeEach(() => {
  process.env.NEXT_PUBLIC_STELLAR_NETWORK = "MAINNET";
  process.env.NEXT_PUBLIC_MAINNET_ENABLED = "true";
  process.env.NEXT_PUBLIC_CONTRACT_ID = CONTRACT;
  process.env.NEXT_PUBLIC_API_BASE_URL = "https://api.example.test";
  manifest = {
    version: 1,
    network: "PUBLIC",
    contractId: CONTRACT,
    deployedAt: new Date().toISOString(),
  };
  capability = {
    schemaVersion: 1,
    apiVersion: "1",
    network: "PUBLIC",
    contractId: CONTRACT,
    mutationsEnabled: true,
  };
  walletNetwork = "PUBLIC";
  walletAddress = ADDRESS;
  walletWindow.freighterApi = {
    getNetworkDetails: jest.fn(async () => ({ network: walletNetwork })),
    getAddress: jest.fn(async () => ({ address: walletAddress })),
  };
  global.fetch = jest.fn(
    async (url) =>
      ({
        ok: true,
        json: async () => (String(url).endsWith("/api/v1/readiness") ? capability : manifest),
      }) as Response,
  );
});

afterEach(() => {
  process.env = { ...originalEnv };
  global.fetch = originalFetch;
  delete walletWindow.freighterApi;
  delete walletWindow.freighter;
});

it.each(["FUTURENET", "private", "", "fakeMAINNET", "0x1"])(
  "keeps %s read-only without contacting a wallet or API",
  async (network) => {
    process.env.NEXT_PUBLIC_STELLAR_NETWORK = network;
    expect(initialNetworkReadiness().mode).toBe("read-only");
    expect((await verifyNetworkReadiness()).mode).toBe("read-only");
    expect(fetch).not.toHaveBeenCalled();
  },
);

it("preserves the supported testnet without new release dependencies", async () => {
  delete process.env.NEXT_PUBLIC_STELLAR_NETWORK;
  delete walletWindow.freighterApi;
  expect(initialNetworkReadiness().mode).toBe("testnet");
  expect((await verifyNetworkReadiness()).mode).toBe("testnet");
  expect(fetch).not.toHaveBeenCalled();
});

it.each([undefined, "false", "TRUE"])("requires explicit mainnet opt-in (%s)", async (flag) => {
  if (flag === undefined) delete process.env.NEXT_PUBLIC_MAINNET_ENABLED;
  else process.env.NEXT_PUBLIC_MAINNET_ENABLED = flag;
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
  expect(fetch).not.toHaveBeenCalled();
});

it("requires all release gates and accepts exact PUBLIC/MAINNET aliases", async () => {
  expect(normalizeNetwork(" mainnet ")).toBe("PUBLIC");
  expect(initialNetworkReadiness().mode).toBe("read-only");
  expect((await verifyNetworkReadiness({ address: ADDRESS })).mode).toBe("mainnet-ready");
  expect(fetch).toHaveBeenCalledWith(
    "https://api.example.test/api/v1/readiness",
    expect.objectContaining({ cache: "no-store" }),
  );
});

it.each(["MAINNET", " mainnet ", "PUBLIC"])(
  "the existing connection guard accepts the %s configuration",
  (network) => {
    process.env.NEXT_PUBLIC_STELLAR_NETWORK = network;
    jest.isolateModules(() => {
      const { REQUIRED_STELLAR_NETWORK, checkNetworkMatch } = require("@/lib/walletErrors");
      expect(REQUIRED_STELLAR_NETWORK).toBe("PUBLIC");
      expect(checkNetworkMatch("PUBLIC")).toBeNull();
    });
  },
);

it.each([
  { schemaVersion: 2 },
  { apiVersion: "2" },
  { network: "TESTNET" },
  { contractId: "another-contract" },
  { mutationsEnabled: false },
])("rejects incompatible API capability %j", async (change) => {
  Object.assign(capability, change);
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
});

it.each([
  { version: 2 },
  { contractId: "" },
  { contractId: "another-contract" },
  { network: "TESTNET" },
  { deployedAt: "invalid" },
  { deployedAt: new Date(Date.now() - 25 * 3600_000).toISOString() },
  { deployedAt: new Date(Date.now() + 3600_000).toISOString() },
])("rejects invalid contract manifest %j", async (change) => {
  Object.assign(manifest, change);
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
});

it("rejects missing contract, missing wallet, and a failed wallet lookup", async () => {
  delete process.env.NEXT_PUBLIC_CONTRACT_ID;
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
  process.env.NEXT_PUBLIC_CONTRACT_ID = CONTRACT;
  delete walletWindow.freighterApi;
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
  walletWindow.freighterApi = {
    getNetworkDetails: async () => {
      throw new Error("locked");
    },
  };
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
});

it("rejects an incorrect passphrase even if the wallet names mainnet", async () => {
  walletWindow.freighterApi.getNetworkDetails = async () => ({
    network: "PUBLIC",
    networkPassphrase: "private network",
  });
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
});

it("supports the existing legacy Stellar wallet bridge", async () => {
  delete walletWindow.freighterApi;
  walletWindow.freighter = {
    getNetwork: async () => "PUBLIC",
    getPublicKey: async () => ADDRESS,
  };
  expect((await verifyNetworkReadiness({ address: ADDRESS })).mode).toBe("mainnet-ready");
});

it.each(["getNetworkDetails", "getAddress"])(
  "rejects an SDK error from %s even when stale identity fields coexist",
  async (method) => {
    walletWindow.freighterApi[method] = async () => ({
      network: "PUBLIC",
      address: ADDRESS,
      error: { code: -1, message: "Wallet is locked" },
    });
    expect((await verifyNetworkReadiness()).mode).toBe("read-only");
    expect(fetch).not.toHaveBeenCalled();
  },
);

it.each(["account", "network", "provider", "generation"])(
  "invalidates %s transitions while checking the API",
  async (transition) => {
    let current = true;
    (fetch as jest.Mock).mockImplementation(async (url) => {
      const api = String(url).endsWith("/api/v1/readiness");
      if (api) {
        if (transition === "account") walletAddress = "another-account";
        if (transition === "network") walletNetwork = "TESTNET";
        if (transition === "provider") walletWindow.freighterApi = { ...walletWindow.freighterApi };
        if (transition === "generation") current = false;
      }
      return { ok: true, json: async () => (api ? capability : manifest) };
    });
    expect(
      (await verifyNetworkReadiness({ address: ADDRESS, isCurrent: () => current })).mode,
    ).toBe("read-only");
  },
);

it.each(["HTTP", "JSON", "network"])("fails closed on API %s errors", async (failure) => {
  (fetch as jest.Mock).mockImplementation(async (url) => {
    if (!String(url).endsWith("/api/v1/readiness")) return { ok: true, json: async () => manifest };
    if (failure === "network") throw new Error("offline");
    return {
      ok: failure !== "HTTP",
      json: async () => {
        throw new Error("bad JSON");
      },
    };
  });
  expect((await verifyNetworkReadiness()).mode).toBe("read-only");
});

it("times out a wallet that never responds without enabling writes", async () => {
  jest.useFakeTimers();
  try {
    walletWindow.freighterApi.getNetworkDetails = () => new Promise(() => {});
    const result = verifyNetworkReadiness();
    await jest.advanceTimersByTimeAsync(10_000);
    expect((await result).mode).toBe("read-only");
  } finally {
    jest.useRealTimers();
  }
});

const intent = { id: "release-test", params: {}, createdAt: 1 };
it("blocks direct runner submission, even without a disabled button", async () => {
  delete process.env.NEXT_PUBLIC_MAINNET_ENABLED;
  const submit = jest.fn(async () => ({ hash: "never" }));
  const result = await runTransactionWithSequenceRecovery({ intent, address: ADDRESS, submit });
  expect(result.status).toBe("failed");
  expect(result.attempts).toBe(0);
  expect(submit).not.toHaveBeenCalled();
});

it("rechecks every automatic retry and stops when the wallet leaves mainnet", async () => {
  const submit = jest.fn(async () => {
    walletNetwork = "TESTNET";
    throw new TransactionSubmitError({
      stage: "pre_submit",
      cause: new Error("temporary simulation error"),
    });
  });
  const result = await runTransactionWithSequenceRecovery({ intent, address: ADDRESS, submit });
  expect(result.status).toBe("failed");
  expect(submit).toHaveBeenCalledTimes(1);
});

it("checks confirmed retries and does not reuse an earlier ready verdict", async () => {
  expect((await verifyNetworkReadiness()).mode).toBe("mainnet-ready");
  capability.mutationsEnabled = false;
  const submit = jest.fn(async () => ({ hash: "never" }));
  const result = await runTransactionWithSequenceRecovery({
    intent,
    address: ADDRESS,
    submit,
    userConfirmedRetry: true,
  });
  expect(result.status).toBe("failed");
  expect(submit).not.toHaveBeenCalled();
});
