/** Test resolution only; never supplies production preview behavior. */
export function buildTradePreview(): never {
  throw new Error(
    "Baseline dependency lib/tradePreview is missing. Mock this unrelated boundary explicitly or restore its implementation.",
  );
}
