import { act, renderHook } from "@testing-library/react";
import { useStellarTransaction } from "@/lib/hooks/useStellarTransaction";
import type { TransactionIntentPayload } from "@/lib/transactionIntent";

jest.mock("@/lib/hooks/useNetworkGuard", () => ({
  useNetworkGuard: () => ({ mutationsDisabled: false, diagnostic: null }),
}));

const ADDRESS = "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF";

const PAYLOAD: TransactionIntentPayload = {
  market: "pool-42",
  outcome: "outcome-1",
  token: "XLM",
  amount: "10",
  destination: ADDRESS,
};

describe("useStellarTransaction intent guard", () => {
  it("blocks signing when the displayed intent diverges from the payload", async () => {
    const submit = jest.fn(async () => ({ hash: "hash-1" }));
    const { result } = renderHook(() =>
      useStellarTransaction<TransactionIntentPayload>({
        address: ADDRESS,
        submit,
        persistTransaction: false,
      }),
    );

    act(() => {
      result.current.setPreviewInputs({ ...PAYLOAD });
    });

    await act(async () => {
      await expect(result.current.run({ ...PAYLOAD, amount: "99" })).rejects.toThrow(
        /changed after you reviewed/i,
      );
    });

    expect(submit).not.toHaveBeenCalled();
    expect(result.current.error?.code).toBe("INTENT_MISMATCH");
  });

  it("allows signing when the displayed intent matches the payload", async () => {
    const submit = jest.fn(async () => ({ hash: "hash-1" }));
    const { result } = renderHook(() =>
      useStellarTransaction<TransactionIntentPayload>({
        address: ADDRESS,
        submit,
        persistTransaction: false,
      }),
    );

    act(() => {
      result.current.setPreviewInputs({ ...PAYLOAD });
    });

    await act(async () => {
      await result.current.run({ ...PAYLOAD });
    });

    expect(submit).toHaveBeenCalledTimes(1);
    expect(result.current.status).toBe("confirmed");
  });

  it("derives the payload intent via deriveIntent for non-payload params", async () => {
    const submit = jest.fn(async () => ({ hash: "hash-1" }));
    type Wrapped = { poolId: number; outcome: number; amount: string };

    const { result } = renderHook(() =>
      useStellarTransaction<Wrapped>({
        address: ADDRESS,
        submit,
        persistTransaction: false,
        deriveIntent: (p) => ({
          market: `pool-${p.poolId}`,
          outcome: `outcome-${p.outcome}`,
          token: "XLM",
          amount: p.amount,
          destination: ADDRESS,
        }),
      }),
    );

    act(() => {
      result.current.setPreviewInputs({ ...PAYLOAD });
    });

    await act(async () => {
      await result.current.run({ poolId: 42, outcome: 1, amount: "10" });
    });

    expect(submit).toHaveBeenCalledTimes(1);
  });
});
