// Closed profiles: no RPC, passphrase, signer, or contract overrides.
const profiles = Object.freeze({
  local: Object.freeze({ id: "local", rpcUrl: "http://localhost:8000/rpc",
    friendbotUrl: "http://localhost:8000/friendbot",
    passphrase: "Standalone Network ; February 2017", allowHttp: true }),
  testnet: Object.freeze({ id: "testnet", rpcUrl: "https://soroban-testnet.stellar.org",
    friendbotUrl: "https://friendbot.stellar.org",
    passphrase: "Test SDF Network ; September 2015", allowHttp: false }),
});

export function selectNetwork(name = "local") {
  if (!Object.hasOwn(profiles, name)) {
    throw new Error(`Unsupported E2E network: ${name}. Only local and testnet are permitted.`);
  }
  return profiles[name];
}

export function assertNetwork(profile, reported) {
  if (reported?.passphrase !== profile.passphrase) {
    throw new Error(`RPC network mismatch for ${profile.id}; refusing funding, deployment, or signing.`);
  }
}

// CLI flags select our private config; discard inherited network/key defaults too.
export function isolatedCliEnv(env) {
  return Object.fromEntries(Object.entries(env).filter(([key]) =>
    !/^(STELLAR_|SOROBAN_)/i.test(key)));
}
