import assert from "node:assert/strict";
import test from "node:test";
import { selectNetwork, assertNetwork, isolatedCliEnv } from "./network-profile.mjs";

test("local remains the default; testnet uses HTTPS and its own network identity", () => {
  assert.equal(selectNetwork().id, "local");
  const testnet = selectNetwork("testnet");
  assert.equal(new URL(testnet.rpcUrl).protocol, "https:");
  assert.equal(new URL(testnet.friendbotUrl).protocol, "https:");
  assert.equal(testnet.allowHttp, false);
  assert.notEqual(testnet.passphrase, selectNetwork().passphrase);
  assert.throws(() => { testnet.rpcUrl = "https://example.com"; }, TypeError);
});

for (const name of ["mainnet", "public", "TESTNET", "", "constructor", "__proto__", null]) {
  test(`refuses unsupported network ${JSON.stringify(name)}`, () => {
    assert.throws(() => selectNetwork(name), /Only local and testnet/);
  });
}

for (const name of ["local", "testnet"]) {
  test(`${name} refuses mainnet, the other network, and malformed RPC identity`, () => {
    const profile = selectNetwork(name);
    assert.doesNotThrow(() => assertNetwork(profile, { passphrase: profile.passphrase }));
    for (const reported of [undefined, {}, { passphrase: "" },
      { passphrase: "Public Global Stellar Network ; September 2015" },
      { passphrase: selectNetwork(name === "local" ? "testnet" : "local").passphrase }]) {
      assert.throws(() => assertNetwork(profile, reported), /refusing funding, deployment, or signing/);
    }
  });
}

test("subprocesses cannot inherit Stellar credentials or mainnet defaults", () => {
  const inherited = { PATH: "/tools", HOME: "/home/runner", CI: "true",
    STELLAR_NETWORK: "mainnet", STELLAR_SECRET_KEY: "fake-test-value",
    SOROBAN_RPC_URL: "https://example.com", stellar_account: "production" };
  assert.deepEqual(isolatedCliEnv(inherited), { PATH: "/tools", HOME: "/home/runner", CI: "true" });
  assert.equal(inherited.STELLAR_NETWORK, "mainnet", "parent environment is not mutated");
});
