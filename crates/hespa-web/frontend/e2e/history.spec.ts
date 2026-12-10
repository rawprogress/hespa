// Paged history: long threads open on their newest events (a tail window), render
// virtualized, load older pages when scrolled to the top and still reach search hits
// outside the window. The `long history` turn of e2e.json emits ~450 events.

import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { composer, onboardBot, sendPrompt } from "./helpers";

const BOT = "pager";
const FIRST_REPLY = "Replay reply to: first message";

async function seedLongThread(page: Page, hespa: Parameters<typeof onboardBot>[1]) {
  await onboardBot(page, hespa, BOT);
  await sendPrompt(page, BOT, "first message");
  await expect(page.getByText(FIRST_REPLY)).toBeVisible();
  await sendPrompt(page, BOT, "long history please");
  await expect(page.getByText("Long history done.")).toBeVisible({ timeout: 30_000 });
  // Reopen the thread: now it arrives as a tail window.
  await page.reload();
  await expect(page.getByText("Long history done.")).toBeVisible();
}

test("a long thread opens on its newest messages and loads older ones at the top", async ({
  page,
  hespa,
}) => {
  await seedLongThread(page, hespa);
  const scroller = page.getByTestId("timeline-scroll");
  const list = page.getByTestId("timeline-virtual");
  await expect(list).toBeVisible();
  // ~300 rows are loaded, only the ones near the viewport are mounted.
  expect(await list.locator("[data-tl-id]").count()).toBeLessThan(80);
  // The first turn is outside the window.
  await expect(page.getByText(FIRST_REPLY)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Load older messages" })).toBeAttached();

  // Scroll to the top: the older page loads and the rows on screen stay in place.
  await scroller.evaluate((el) => {
    el.scrollTop = 0;
  });
  const anchor = page.getByText("long history please", { exact: true });
  await expect(anchor).toBeVisible();
  await expect(page.getByText(FIRST_REPLY)).toHaveCount(1);
  await expect(anchor).toBeInViewport();
  await expect(page.getByRole("button", { name: /Load older messages|Loading older messages/ })).toHaveCount(0);

  // Everything is loaded now: the first turn is just above.
  await scroller.evaluate((el) => {
    el.scrollTop = 0;
  });
  await expect(page.getByText(FIRST_REPLY)).toBeVisible();
});

test("a search hit older than the loaded window loads its page and is highlighted", async ({
  page,
  hespa,
}) => {
  await seedLongThread(page, hespa);
  await expect(page.getByText(FIRST_REPLY)).toHaveCount(0);

  const box = composer(page, BOT);
  await box.fill("/search first message");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Search Transcript History" });
  // Search hits mark the matched words: `Replay reply to: [first] [message]`.
  const hit = dialog.getByRole("button").filter({ hasText: /Replay reply to:/ });
  await expect(hit).toBeVisible();
  await hit.click();
  await expect(dialog).toBeHidden();

  await expect(page.getByText(FIRST_REPLY)).toBeInViewport();
  await expect(page.locator(".hespa-jump-highlight")).toHaveCount(1);
  await expect(page).toHaveURL(/#seq-\d+$/);
});
