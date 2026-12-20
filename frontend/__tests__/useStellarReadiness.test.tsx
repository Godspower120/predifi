import { act, renderHook } from "@testing-library/react";
import { useStellarTransaction } from "@/lib/hooks/useStellarTransaction";

jest.mock("@/lib/hooks/useNetworkGuard", () => ({
  useNetworkGuard: () => ({ mutationsDisabled: false, diagnostic: null }),
}));
// The upstream hook imports a preview module that is absent from the checkout.
// Isolate this unrelated baseline gap so these tests exercise submission guards.
jest.mock("@/lib/tradePreview", () => ({ buildTradePreview: jest.fn() }), { virtual: true });

const ADDRESS = "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF";
const originalEnv = { ...process.env };
const originalFetch = global.fetch;
const walletWindow = window as Window & { freighterApi?: unknown };

afterEach(() => {
  process.env = { ...originalEnv };
  global.fetch = originalFetch;
  delete walletWindow.freighterApi;
});

it("cannot bypass the submit gate with mutationsDisabled=false", async () => {
  process.env.NEXT_PUBLIC_STELLAR_NETWORK = "FUTURENET";
  const submit = jest.fn(async () => ({ hash: "never" }));
  const { result } = renderHook(() =>
    useStellarTransaction({
      address: ADDRESS,
      submit,
      mutationsDisabled: false,
      persistTransaction: false,
    }),
  );
  await act(async () => {
    await result.current.run({});
  });
  expect(result.current.status).toBe("failed");
  expect(result.current.error?.title).toBe("Read-only network");
  expect(submit).not.toHaveBeenCalled();
});

it("invalidates a ready response after the signing account changes away and back", async () => {
  process.env.NEXT_PUBLIC_STELLAR_NETWORK = "PUBLIC";
  process.env.NEXT_PUBLIC_MAINNET_ENABLED = "true";
  process.env.NEXT_PUBLIC_CONTRACT_ID = "contract";
  let resolveCapability!: (value: unknown) => void;
  const pending = new Promise((resolve) => {
    resolveCapability = resolve;
  });
  const manifest = {
    version: 1,
    network: "PUBLIC",
    contractId: "contract",
    deployedAt: new Date().toISOString(),
  };
  walletWindow.freighterApi = {
    getNetworkDetails: async () => ({ network: "PUBLIC" }),
    getAddress: async () => ({ address: ADDRESS }),
  };
  global.fetch = jest.fn(
    async (url) =>
      ({
        ok: true,
        json: async () => (String(url).endsWith("/api/v1/readiness") ? pending : manifest),
      }) as Response,
  );
  const submit = jest.fn(async () => ({ hash: "never" }));
  const { result, rerender } = renderHook(
    ({ address }) =>
      useStellarTransaction({
        address,
        network: "PUBLIC",
        submit,
        persistTransaction: false,
      }),
    { initialProps: { address: ADDRESS } },
  );
  let execution: ReturnType<typeof result.current.run>;
  await act(async () => {
    execution = result.current.run({});
  });
  await act(async () => {
    rerender({ address: "another-account" });
  });
  await act(async () => {
    rerender({ address: ADDRESS });
  });
  await act(async () => {
    resolveCapability({
      schemaVersion: 1,
      apiVersion: "1",
      network: "PUBLIC",
      contractId: "contract",
      mutationsEnabled: true,
    });
    await execution!;
  });
  expect(submit).not.toHaveBeenCalled();
  expect(result.current.status).toBe("idle");
  expect(result.current.error).toBeUndefined();
});
