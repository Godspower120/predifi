const nextJest = require("next/jest");

const createJestConfig = nextJest({
  dir: "./",
});

/** @type {import('jest').Config} */
const customJestConfig = {
  // `jest.setup.js` registers jest-axe's `toHaveNoViolations` matcher (and the
  // jest-dom matchers) for every suite, including the a11y journey tests.
  setupFilesAfterEnv: ["<rootDir>/jest.setup.js"],
  testEnvironment: "jest-environment-jsdom",
  moduleNameMapper: {
    // The upstream preview source is currently absent. Prefer it when restored;
    // otherwise fail explicitly unless a focused test mocks this boundary.
    "^@/lib/tradePreview$": [
      "<rootDir>/lib/tradePreview",
      "<rootDir>/test-utils/missingTradePreview.ts",
    ],
    "^@/(.*)$": "<rootDir>/$1",
  },
  // ── Accessibility journeys (Issue #351) ───────────────────────────────────
  //
  // Route-level axe + keyboard-only journeys live in
  // `__tests__/a11y-journeys/`. They are matched by the generic patterns below,
  // but the explicit entry keeps them discoverable and guarantees they run even
  // if the generic patterns are ever narrowed.
  testMatch: [
    "<rootDir>/__tests__/a11y-journeys/**/*.[jt]s?(x)",
    "**/__tests__/**/*.[jt]s?(x)",
    "**/?(*.)+(spec|test).[jt]s?(x)",
  ],

  // Journey tests drive full route transitions and dialogs; give them room so
  // CI does not flake on slower runners.
  testTimeout: 20000,
  // Playwright specs live under visual/ and are run by Playwright, not Jest.
  testPathIgnorePatterns: ["/node_modules/", "<rootDir>/visual/"],

  // ── Coverage (Issue #1812) ────────────────────────────────────────────────
  //
  // `collectCoverageFrom` is explicit rather than left to Jest's default of
  // "files a test happened to import". The default reports coverage only for
  // code the tests already touch, so a component with no test at all is simply
  // absent from the report — which makes the number look far better than the
  // reality and hides exactly the gap this is meant to surface.
  collectCoverageFrom: [
    "app/**/*.{ts,tsx}",
    "components/**/*.{ts,tsx}",
    "lib/**/*.{ts,tsx}",
    "hooks/**/*.{ts,tsx}",
    // Generated, config, and type-only files carry no logic to cover and would
    // just dilute the percentage.
    "!**/*.d.ts",
    "!**/node_modules/**",
    "!**/.next/**",
    "!**/*.stories.{ts,tsx}",
    "!**/layout.tsx",
    "!**/loading.tsx",
    "!**/not-found.tsx",
  ],

  coverageDirectory: "coverage",

  // `text-summary` for the one-line CI figure, `text` for the per-file table
  // the workflow turns into the job summary, `json-summary` for machine reads,
  // and `lcov` for the HTML artifact.
  coverageReporters: ["text", "text-summary", "json-summary", "lcov"],

  // Deliberately NOT set: `coverageThreshold`.
  //
  // 5 test files against 51 components means any honest threshold would fail
  // on day one, and a red check nobody can fix gets marked non-blocking and
  // then ignored. The immediate goal is a visible number that makes the gap
  // impossible to miss. Once it has been driven up, set a floor here at
  // slightly below the achieved figure so it can only go up.

  // ── ESM packages (react-intl and its dependencies are ESM-only) ──────────
  //
  // next/jest sets transformIgnorePatterns to skip node_modules by default.
  // ESM-only packages must be excluded from that skip so they get transformed
  // by SWC/Babel. We extend the final config after createJestConfig resolves
  // it rather than overriding the array outright, so other next/jest defaults
  // are preserved.
};

// next/jest returns an async function; wrap it to inject the ESM transform
// exclusion after resolution.
const jestConfigWithEsm = async (...args) => {
  const config = await createJestConfig(customJestConfig)(...args);

  // Packages that ship as pure ESM and must be transformed by Jest.
  // Pattern: exclude them from the node_modules ignore rule.
  const esmPackages = [
    "react-intl",
    "intl-messageformat",
    "@formatjs/ecma402-abstract",
    "@formatjs/fast-memoize",
    "@formatjs/icu-messageformat-parser",
    "@formatjs/icu-skeleton-parser",
    "@formatjs/intl",
    "@formatjs/intl-localematcher",
  ].join("|");

  config.transformIgnorePatterns = [
    `/node_modules/(?!(${esmPackages})/)`,
    "^.+\\.module\\.(css|sass|scss)$",
  ];

  return config;
};

module.exports = jestConfigWithEsm;
