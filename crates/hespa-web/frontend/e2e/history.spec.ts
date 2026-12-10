// Paged history: long threads open on their newest events (a tail window), render
// virtualized, load older pages when scrolled to the top and still reach search hits
// outside the window: close ones by loading down to them, far ones by loading a window
// around them and paging forward to the live tail again. The `long history` turn of
// e2e.json emits ~450 events, `deep history` ~960.

import type { Locator, Page } from "@playwright/test";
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
  // The turn streams hundreds of events: wait for its last reply, the view follows it.
  await sendPrompt(page, BOT, prompt, { echo: false });
  await expect(page.getByText(done)).toBeVisible({ timeout: 30_000 });
  // Reopen the thread: now it arrives as a tail window.
  await page.reload();
  await expect(page.getByText(done)).toBeVisible();
}

/**
 * Scrolls the timeline like a user does: the wheel event marks the scroll as the user's
 * (programmatic scrolls never unpin the view from the bottom).
 */
async function userScroll(scroller: Locator, to: "top" | "bottom") {
  await scroller.evaluate((el, where) => {
    el.dispatchEvent(
      new WheelEvent("wheel", { deltaY: where === "top" ? -120 : 120, bubbles: true })
    );
    el.scrollTop = where === "top" ? 0 : el.scrollHeight;
  }, to);
}

async function openSearchHit(page: Page) {
  const box = composer(page, BOT);
  await box.fill("/search first message");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Search Transcript History" });
  // Search hits mark the matched words: `Replay reply to: [first] [message]`.
  const hit = dialog.getByRole("button").filter({ hasText: /Replay reply to:/ });
  await expect(hit).toBeVisible();
  await hit.click();
  await expect(dialog).toBeHidden();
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
  await userScroll(scroller, "top");
  const anchor = page.getByText("long history please", { exact: true });
  await expect(anchor).toBeVisible();
  await expect(page.getByText(FIRST_REPLY)).toHaveCount(1);
  await expect(anchor).toBeInViewport();
  await expect(page.getByRole("button", { name: /Load older messages|Loading older messages/ })).toHaveCount(0);

  // Everything is loaded now: the first turn is just above.
  await userScroll(scroller, "top");
  await expect(page.getByText(FIRST_REPLY)).toBeVisible();
});

test("a search hit older than the loaded window loads its page and is highlighted", async ({
  page,
  hespa,
}) => {
  await seedLongThread(page, hespa);
  await expect(page.getByText(FIRST_REPLY)).toHaveCount(0);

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

  // "Latest" goes straight back to the newest messages.
  await page.getByTestId("timeline-latest").click();
  await expect(page.getByText(done)).toBeInViewport();
  await expect(page.getByRole("button", { name: "Load newer messages" })).toHaveCount(0);

  // Jump far back again, then scroll down: newer pages load until the window reaches
  // the live tail.
  await openSearchHit(page);
  await expect(page.getByText(FIRST_REPLY)).toBeInViewport();
  await expect(page.getByText(done)).toHaveCount(0);
  const scroller = page.getByTestId("timeline-scroll");
  await expect
    .poll(
      async () => {
        await userScroll(scroller, "bottom");
        return page.getByText(done).count();
      },
      { timeout: 20_000 }
    )
    .toBe(1);
  await expect(page.getByRole("button", { name: /Load newer messages|Loading newer/ })).toHaveCount(0);

  // Live again: a new turn shows up at the bottom.
  await sendPrompt(page, BOT, "after the jump");
  await expect(page.getByText("Replay reply to: after the jump")).toBeVisible();
});

test.describe("on a slow CPU", () => {
  // CI runners are several times slower than a laptop: rows measured by the virtualizer
  // moved the scroll position there, which unpinned the view and left a long live turn
  // stuck mid-way.
  test.use({ cpuSlowdown: 6 });

  test("a long live turn is followed to its last reply", async ({ page, hespa }) => {
    await onboardBot(page, hespa, BOT);
    await sendPrompt(page, BOT, "long history please", { echo: false });
    await expect(page.getByText("Long history done.")).toBeInViewport({ timeout: 30_000 });
    await expect(page.getByTestId("timeline-latest")).toBeHidden();
  });
});
