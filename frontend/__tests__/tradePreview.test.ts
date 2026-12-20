import { buildTradePreview, type TradePreviewInputs } from "@/lib/tradePreview";

const INPUTS: TradePreviewInputs = {
  market: "pool-42",
  outcome: "outcome-1",
  token: "XLM",
  amount: "10",
  destination: "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF",
};

describe("buildTradePreview", () => {
  it("derives the human-readable intent from the exact payload", () => {
    const preview = buildTradePreview(INPUTS);

    expect(preview.intent).toEqual({
      market: "pool-42",
      outcome: "outcome-1",
      token: "XLM",
      amount: "10",
      destination: INPUTS.destination,
    });
  });

  it("defaults to a pending simulation with null estimates", () => {
    const preview = buildTradePreview(INPUTS);

    expect(preview.simulationStatus).toBe("pending");
    expect(preview.estimatedPosition).toBeNull();
    expect(preview.balanceAfterFees).toBeNull();
  });

  it("carries a fingerprint derived from the payload", () => {
    const a = buildTradePreview(INPUTS);
    const b = buildTradePreview({ ...INPUTS });

    expect(a.fingerprint).toBe(b.fingerprint);
  });

  it("merges a succeeded simulation result without altering the intent", () => {
    const preview = buildTradePreview(INPUTS, {
      simulationStatus: "succeeded",
      estimatedPosition: 6.25,
      balanceAfterFees: 40,
    });

    expect(preview.simulationStatus).toBe("succeeded");
    expect(preview.estimatedPosition).toBe(6.25);
    expect(preview.balanceAfterFees).toBe(40);
    expect(preview.intent.amount).toBe("10");
  });

  it("marks a failed simulation", () => {
    const preview = buildTradePreview(INPUTS, { simulationStatus: "failed" });

    expect(preview.simulationStatus).toBe("failed");
    expect(preview.estimatedPosition).toBeNull();
    expect(preview.balanceAfterFees).toBeNull();
  });
});
