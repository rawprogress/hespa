// Paged history: long threads open on their newest events (a tail window), render
// virtualized, load older pages when scrolled to the top and still reach search hits
// outside the window: close ones by loading down to them, far ones by loading a window
// around them and paging forward to the live tail again. The `long history` turn of
// e2e.json emits ~450 events, `deep history` ~960.

import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { composer, onboardBot, sendPrompt } from "./helpers";

const BOT = "pager";
const FIRST_REPLY = "Replay reply to: first message";

async function seedLongThread(
  page: Page,
  hespa: Parameters<typeof onboardBot>[1],
  prompt = "long history please",
  done = "Long history done."
) {
  await onboardBot(page, hespa, BOT);
  await sendPrompt(page, BOT, "first message");
  await expect(page.getByText(FIRST_REPLY)).toBeVisible();
  await sendPrompt(page, BOT, prompt);
  await expect(page.getByText(done)).toBeVisible({ timeout: 30_000 });
  // Reopen the thread: now it arrives as a tail window.
  await page.reload();
  await expect(page.getByText(done)).toBeVisible();
}

async function openSearchHit(page: Page) {
  await openSearchHit(page);
  await expect(page.getByText(FIRST_REPLY)).toBeInViewport();
  await expect(page.locator(".hespa-jump-highlight")).toHaveCount(1);
  await expect(page).toHaveURL(/#seq-\d+$/);
});

test("a search hit far back loads a window around it, then pages forward to the live tail", async ({
  page,
  hespa,
}) => {
  const done = "Deep history done.";
  await seedLongThread(page, hespa, "deep history please", done);
  await openSearchHit(page);

  // Only a window around the hit is loaded: the newest messages are not.
  await expect(page.getByText(FIRST_REPLY)).toBeInViewport();
  await expect(page.locator(".hespa-jump-highlight")).toHaveCount(1);
  await expect(page.getByText(done)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Load newer messages" })).toBeAttached();
  await expect(page.getByTestId("timeline-latest")).toBeVisible();

  // Scrolling down loads newer pages until the window reaches the live tail.
  const scroller = page.getByTestId("timeline-scroll");
  await expect
    .poll(
      async () => {
        await scroller.evaluate((el) => {
          el.scrollTop = el.scrollHeight;
        });
        return page.getByText(done).count();
      },
      { timeout: 20_000 }
    )
    .toBe(1);
  await expect(page.getByRole("button", { name: /Load newer messages|Loading newer/ })).toHaveCount(0);

  // Jump back far, then straight to the newest messages with "Latest".
  await openSearchHit(page);
  await expect(page.getByText(FIRST_REPLY)).toBeInViewport();
  await expect(page.getByText(done)).toHaveCount(0);
  await page.getByTestId("timeline-latest").click();
  await expect(page.getByText(done)).toBeInViewport();
  await expect(page.getByRole("button", { name: "Load newer messages" })).toHaveCount(0);

  // Live again: a new turn shows up at the bottom.
  await sendPrompt(page, BOT, "after the jump");
  await expect(page.getByText("Replay reply to: after the jump")).toBeVisible();
});
