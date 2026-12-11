import { defineConfig, devices } from "@playwright/test";

// End-to-end smoke suite for the embedded Web PWA. Every test gets its own
// `hespa daemon run --replay builtin:e2e` in a fresh temp data dir (see
// e2e/fixtures.ts), so desktop and mobile never share state. Run it with
// `make e2e` from the repository root.

const CI = !!process.env.CI;

export default defineConfig({
  testDir: "./e2e",
  testMatch: "**/*.spec.ts",
  outputDir: "./test-results",
  fullyParallel: true,
  forbidOnly: CI,
  retries: CI ? 1 : 0,
  // Each worker binds its own daemon port (HESPA_E2E_PORT + parallel index).
  workers: CI ? 2 : 4,
  timeout: 60_000,
  expect: { timeout: 15_000 },
  reporter: CI
    ? [["github"], ["list"], ["html", { open: "never", outputFolder: "playwright-report" }]]
    : [["list"], ["html", { open: "never", outputFolder: "playwright-report" }]],
  use: {
    // The UI's motion collapses to short fades under reduced motion, so tests never wait
    // on springs or slides.
    reducedMotion: "reduce",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    video: "off",
  },
  projects: [
    {
      name: "desktop",
      use: {
        ...devices["Desktop Chrome"],
        viewport: { width: 1440, height: 900 },
      },
    },
    {
      name: "mobile",
      use: { ...devices["Pixel 7"] },
    },
  ],
});
