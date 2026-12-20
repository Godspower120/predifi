import {
  assertIntentMatchesPayload,
  computeIntentFingerprint,
  describeTransactionIntent,
  INTENT_FIELDS,
  intentDivergences,
  intentsMatch,
  isTransactionIntentPayload,
  type TransactionIntentPayload,
} from "@/lib/transactionIntent";

const PAYLOAD: TransactionIntentPayload = {
  market: "pool-42",
  outcome: "outcome-1",
  token: "XLM",
  amount: "10.5",
  destination: "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF",
};

describe("describeTransactionIntent", () => {
  it("projects every intent field verbatim from the payload", () => {
    const intent = describeTransactionIntent(PAYLOAD);

    expect(intent).toEqual({
      market: "pool-42",
      outcome: "outcome-1",
      token: "XLM",
      amount: "10.5",
      destination: PAYLOAD.destination,
    });
  });

  it("never reformats or rounds the amount", () => {
    const intent = describeTransactionIntent({
      ...PAYLOAD,
      amount: "0.100000000000000000",
    });

    expect(intent.amount).toBe("0.100000000000000000");
  });
});

describe("computeIntentFingerprint", () => {
  it("is stable for payloads with equal field values", () => {
    const a = computeIntentFingerprint(PAYLOAD);
    const b = computeIntentFingerprint({ ...PAYLOAD });
    expect(a).toBe(b);
  });

  it("changes when any single field diverges", () => {
    const base = computeIntentFingerprint(PAYLOAD);
    for (const field of INTENT_FIELDS) {
      const next = computeIntentFingerprint({
        ...PAYLOAD,
        [field]: `${PAYLOAD[field]}-changed`,
      });
      expect(next).not.toBe(base);
    }
  });

  it("is order-independent across the payload keys", () => {
    const reordered: TransactionIntentPayload = {
      destination: PAYLOAD.destination,
      amount: PAYLOAD.amount,
      token: PAYLOAD.token,
      outcome: PAYLOAD.outcome,
      market: PAYLOAD.market,
    };
    expect(computeIntentFingerprint(reordered)).toBe(computeIntentFingerprint(PAYLOAD));
  });
});

describe("intentDivergences", () => {
  it("is empty when the display matches the payload", () => {
    expect(intentDivergences(PAYLOAD, { ...PAYLOAD })).toEqual([]);
    expect(intentsMatch(PAYLOAD, { ...PAYLOAD })).toBe(true);
  });

  it("lists every field that diverges", () => {
    const displayed: TransactionIntentPayload = {
      ...PAYLOAD,
      market: "pool-99",
      amount: "99",
    };

    expect(intentDivergences(displayed, PAYLOAD)).toEqual(["market", "amount"]);
    expect(intentsMatch(displayed, PAYLOAD)).toBe(false);
  });
});

describe("assertIntentMatchesPayload", () => {
  it("does not throw when display and payload match", () => {
    expect(() => assertIntentMatchesPayload(PAYLOAD, { ...PAYLOAD })).not.toThrow();
  });

  it("throws and names the diverging fields when they do not match", () => {
    const displayed: TransactionIntentPayload = {
      ...PAYLOAD,
      outcome: "outcome-2",
    };

    expect(() => assertIntentMatchesPayload(displayed, PAYLOAD)).toThrow("outcome");
  });
});

describe("isTransactionIntentPayload", () => {
  it("accepts a complete payload", () => {
    expect(isTransactionIntentPayload(PAYLOAD)).toBe(true);
  });

  it("rejects null, primitives and partial payloads", () => {
    expect(isTransactionIntentPayload(null)).toBe(false);
    expect(isTransactionIntentPayload("pool-42")).toBe(false);
    expect(isTransactionIntentPayload({ ...PAYLOAD, destination: undefined })).toBe(false);
    expect(isTransactionIntentPayload({ ...PAYLOAD, amount: 10 })).toBe(false);
  });
});
