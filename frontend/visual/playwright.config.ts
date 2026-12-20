import path from "node:path";
import { defineConfig } from "@playwright/test";

const PORT = 3100;
const BASE_URL = `http://127.0.0.1:${PORT}`;

/**
 * Visual regression configuration.
 *
 * Every value that can change pixels is pinned here rather than inherited from
 * the runner: browser build (the installed Playwright Chromium), viewport,
 * scale, locale, timezone, colour scheme, motion preference, fonts (vendored
 * under public/fonts and loaded by next/font/local), and screenshot settings.
 * CI runs the suite inside the matching Playwright Docker image so the browser,
 * system libraries, and rasterisation are identical between runs.
 */
export default defineConfig({
  testDir: path.join(__dirname, "tests"),
  outputDir: path.join(__dirname, "test-results"),
  snapshotPathTemplate: "baselines/{testFilePath}/{arg}{ext}",
  fullyParallel: false,
  workers: 1,
  retries: 0,
  forbidOnly: Boolean(process.env.CI),
  timeout: 60_000,
  expect: {
    timeout: 15_000,
    toHaveScreenshot: {
      animations: "disabled",
      caret: "hide",
      scale: "css",
      maxDiffPixels: 0,
      threshold: 0,
      stylePath: path.join(__dirname, "fixtures", "deterministic.css"),
    },
  },
  reporter: [["list"], ["html", { outputFolder: path.join(__dirname, "report"), open: "never" }]],
  use: {
    baseURL: BASE_URL,
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
    locale: "en-US",
    timezoneId: "UTC",
    colorScheme: "light",
    reducedMotion: "reduce",
    forcedColors: "none",
    serviceWorkers: "block",
    launchOptions: {
      args: [
        "--font-render-hinting=none",
        "--disable-font-subpixel-positioning",
        "--disable-lcd-text",
        "--force-color-profile=srgb",
        "--force-device-scale-factor=1",
        "--hide-scrollbars",
        "--disable-gpu",
        "--disable-skia-runtime-opts",
        "--disable-partial-raster",
        "--disable-threaded-animation",
        "--disable-threaded-scrolling",
        "--disable-checker-imaging",
        "--disable-image-animation-resync",
      ],
    },
  },
  projects: [{ name: "chromium" }],
  webServer: {
    command: `node_modules/.bin/next start -p ${PORT}`,
    cwd: path.join(__dirname, ".."),
    url: BASE_URL,
    reuseExistingServer: !process.env.CI,
    timeout: 120_000,
    env: { NEXT_TELEMETRY_DISABLED: "1" },
  },
});
