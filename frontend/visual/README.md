# Visual regression tests

Playwright screenshots of the marketing and component pages. The suite exists to
catch unintended visual changes, so every source of pixel noise is pinned and
the approved images live in `visual/baselines/`.

## What is pinned

| Source of drift   | Control                                                                                                                                                                                                                        |
| :---------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Browser build     | `@playwright/test` is pinned to an exact version; CI runs in `mcr.microsoft.com/playwright:v<version>-noble`, whose Chromium matches the npm package.                                                                          |
| Fonts             | DM Mono (300/400/500) is vendored in `public/fonts` (SIL Open Font License, see `public/fonts/OFL.txt`) and loaded with `next/font/local`; Tailwind `font-sans` and `font-mono` both resolve to it, so no system font is used. |
| Locale / timezone | `locale: "en-US"`, `timezoneId: "UTC"`.                                                                                                                                                                                        |
| Viewport / scale  | `1280x800`, `deviceScaleFactor: 1`, CSS-pixel screenshots, `--force-device-scale-factor=1`.                                                                                                                                    |
| Colour / motion   | `colorScheme: "light"`, `reducedMotion: "reduce"`, `--force-color-profile=srgb`; animations and transitions are disabled in `fixtures/deterministic.css`.                                                                      |
| Rasterisation     | `--font-render-hinting=none`, `--disable-font-subpixel-positioning`, `--disable-lcd-text`, `--disable-gpu`.                                                                                                                    |
| Time              | `page.clock.setFixedTime(2026-01-01T00:00:00Z)` before navigation.                                                                                                                                                             |
| Lazy sections     | Tests wait for `networkidle`, `document.fonts.ready`, decoded images, and the disappearance of `next/dynamic` skeleton placeholders.                                                                                           |
| Comparison        | `maxDiffPixels: 0`, `threshold: 0`, caret hidden, animations disabled.                                                                                                                                                         |

## Run locally

```bash
cd frontend
pnpm install
pnpm exec playwright install chromium
pnpm run build:visual      # production build; lint is skipped, see below
pnpm run test:visual
```

`build:visual` uses `next build --no-lint` because the repository currently has
pre-existing ESLint errors in `components/examples/` that are unrelated to
visual testing. Remove `--no-lint` once those are fixed.

Screenshots are compared against `visual/baselines/pages.spec.ts/*.png`. On
failure Playwright writes expected/actual/diff images to
`visual/test-results/` and an HTML report to `visual/report/`.

## Updating baselines

Only regenerate baselines when the visual change is intentional:

```bash
pnpm run test:visual:update
```

Then:

1. Inspect every changed PNG in `visual/baselines/`.
2. Commit the images with the code change.
3. Add the `visual-baseline-approved` label to the pull request.

CI runs `visual/scripts/check-baseline-approval.mjs`, which fails when a pull
request changes files under `visual/baselines/` without that label. Reviewers
therefore see the exact images before they become the new reference.

Regenerate baselines in the same Playwright Docker image CI uses:

```bash
docker run --rm -v "$PWD/..:/work" -w /work/frontend \
  mcr.microsoft.com/playwright:v1.66.1-noble \
  bash -lc "corepack pnpm install --frozen-lockfile && pnpm run build:visual && pnpm run test:visual:update"
```

## Adding a page

Add an entry to `pages` in `visual/tests/pages.spec.ts` with a stable `ready`
locator that only exists once lazy sections have rendered, then generate its
baseline. Pages must not depend on a live backend; if a page fetches data, mock
the request with `page.route` before navigation so the fixture stays fixed.
