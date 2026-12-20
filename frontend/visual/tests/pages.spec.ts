import { expect, test, type Page } from "@playwright/test";

/**
 * Frozen wall clock for every screenshot.
 *
 * `setFixedTime` keeps `Date`/`Date.now()` constant without pausing timers, so
 * React hydration and Next.js streaming still run normally.
 */
const FIXED_TIME = new Date("2026-01-01T00:00:00.000Z");

type VisualPage = {
  name: string;
  path: string;
  /** Locator that only exists once the page (including lazy sections) is ready. */
  ready: string;
};

const pages: VisualPage[] = [
  { name: "home", path: "/", ready: "main#main-content" },
  { name: "about", path: "/about", ready: "main#main-content" },
  {
    name: "components-demo",
    path: "/components-demo",
    ready: "text=UI Components Library",
  },
  {
    name: "not-found",
    path: "/visual-regression-missing-page",
    ready: "text=Error 404",
  },
];

async function settle(page: Page) {
  await page.waitForLoadState("load");
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  // Walk the page once so `loading="lazy"` images start fetching, then wait
  // for every image to finish. Without this, off-screen images never load and
  // would be captured as empty boxes.
  await page.evaluate(async () => {
    const step = Math.max(window.innerHeight, 400);
    for (let y = 0; y <= document.documentElement.scrollHeight; y += step) {
      window.scrollTo(0, y);
      await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    }
    window.scrollTo(0, 0);
  });
  await page.waitForFunction(
    () => Array.from(document.images).every((image) => image.complete),
    undefined,
    { timeout: 30_000 },
  );
  // `next/dynamic` fallbacks use animate-pulse; their absence means every
  // deferred section has mounted.
  await page.waitForFunction(
    () => document.querySelectorAll('[class*="animate-pulse"]').length === 0,
    undefined,
    { timeout: 30_000 },
  );
  // Let React commit the final layout before capturing.
  await page.evaluate(
    () =>
      new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      ),
  );
}

for (const spec of pages) {
  test(`${spec.name} matches its approved baseline`, async ({ page }) => {
    await page.clock.setFixedTime(FIXED_TIME);
    // Next.js prefetches linked routes with `?_rsc=` requests. A prefetch for a
    // route that does not exist never finishes, which would keep the page in a
    // loading state; prefetches never affect the rendered pixels.
    await page.route("**/*?_rsc=*", (route) => route.abort());
    await page.goto(spec.path, { waitUntil: "load" });
    await expect(page.locator(spec.ready)).toBeVisible();
    await settle(page);

    await expect(page).toHaveScreenshot(`${spec.name}.png`, {
      fullPage: true,
    });
  });
}
