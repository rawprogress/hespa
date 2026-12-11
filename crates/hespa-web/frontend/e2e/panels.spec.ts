// The floating edge panels around the chat: navigation on the left, the session inspector
// and workspace areas on the right. Runs on a `--demo` daemon (seeded bots and threads).

import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";

test.use({ hespaDemo: true });

async function openChat(page: Page): Promise<void> {
  await page.addInitScript(() => window.localStorage.setItem("hespa_onboarding_dismissed", "1"));
  await page.goto("/b/claude-dev");
  await expect(page.getByRole("textbox", { name: /^Message claude-dev/ })).toBeVisible();
}

const nav = (page: Page) => page.getByRole("dialog", { name: "Workspace navigation" });

test("shortcuts open the panels; Esc closes them and returns focus", async ({ page }) => {
  await openChat(page);
  await page.keyboard.press("Control+b");
  await expect(nav(page)).toBeVisible();
  await expect(nav(page)).toHaveAttribute("aria-modal", "true");
  await page.keyboard.press("Escape");
  await expect(nav(page)).toBeHidden();
  await expect(page.getByRole("button", { name: "Navigation", exact: true })).toBeFocused();

  await page.keyboard.press("Control+i");
  const session = page.getByRole("dialog", { name: "Session" });
  await expect(session).toBeVisible();
  await expect(session.getByRole("region", { name: "Actions" })).toBeVisible();
  // Only one floating panel at a time.
  await page.keyboard.press("Control+b");
  await expect(nav(page)).toBeVisible();
  await expect(session).toBeHidden();
});

test("the palette opens a panel and focus stays in it", async ({ page }) => {
  await openChat(page);
  await page.keyboard.press("Control+k");
  const palette = page.getByRole("dialog", { name: "Command Palette" });
  await page.keyboard.type("Session panel");
  await palette.getByRole("option", { name: /Open Session Panel/ }).click();
  await expect(palette).toBeHidden();
  const session = page.getByRole("dialog", { name: "Session" });
  await expect(session).toBeVisible();
  // The closing palette restores focus to the page; the panel takes it back.
  await expect
    .poll(() => session.evaluate((el) => el.contains(document.activeElement)))
    .toBe(true);
});

test("areas open in the right panel, next to the chat", async ({ page }) => {
  await openChat(page);
  await page.keyboard.press("Control+k");
  const palette = page.getByRole("dialog", { name: "Command Palette" });
  await page.keyboard.type("Memory");
  await palette.getByRole("option", { name: /Memory/ }).first().click();
  const memory = page.getByRole("dialog", { name: "Memory", exact: true });
  await expect(memory).toBeVisible();
  await expect(page).toHaveURL(/\/memory$/);
  // The chat stays behind it.
  await expect(page.getByRole("textbox", { name: /^Message claude-dev/ })).toBeAttached();

  await memory.getByRole("button", { name: "Back to session" }).click();
  await expect(page.getByRole("dialog", { name: "Session" })).toBeVisible();
  await expect(page).not.toHaveURL(/\/memory$/);

  await page.goto("/kanban");
  const kanban = page.getByRole("dialog", { name: "Kanban", exact: true });
  await expect(kanban).toBeVisible();
  await kanban.getByRole("button", { name: "Close panel" }).click();
  await expect(kanban).toBeHidden();
  await expect(page).not.toHaveURL(/\/kanban$/);
});

test("hover peeks a panel; pinning docks it and survives a reload", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name === "mobile", "phones have no hover and no docking");
  await openChat(page);

  // Hover intent opens a peek; leaving it closes again.
  await page.getByRole("button", { name: "Navigation", exact: true }).hover();
  await expect(nav(page)).toBeVisible();
  await expect(nav(page)).not.toHaveAttribute("aria-modal", "true");
  await page.mouse.move(900, 450);
  await expect(nav(page)).toBeHidden();

  // Pin: docked beside the chat (a landmark, not a dialog), resizable, remembered.
  await page.getByRole("button", { name: "Navigation", exact: true }).click();
  await nav(page).getByRole("button", { name: "Pin panel" }).click();
  const docked = page.getByRole("complementary", { name: "Workspace navigation" });
  await expect(docked).toBeVisible();
  const handle = docked.getByRole("separator", { name: "Resize panel" });
  const before = Number(await handle.getAttribute("aria-valuenow"));
  await handle.focus();
  await page.keyboard.press("ArrowRight");
  await expect(handle).toHaveAttribute("aria-valuenow", String(before + 16));

  await page.reload();
  await expect(page.getByRole("complementary", { name: "Workspace navigation" })).toBeVisible();
  await page.getByRole("button", { name: "Unpin panel" }).click();
  await expect(nav(page)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(nav(page)).toBeHidden();
});

/** A one-finger swipe through the DevTools protocol (touch events, not mouse). */
async function swipe(page: Page, from: { x: number; y: number }, to: { x: number; y: number }): Promise<void> {
  const cdp = await page.context().newCDPSession(page);
  const steps = 8;
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [from] });
  for (let i = 1; i <= steps; i++) {
    const x = from.x + ((to.x - from.x) * i) / steps;
    const y = from.y + ((to.y - from.y) * i) / steps;
    await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x, y }] });
  }
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await cdp.detach();
}

test("controls show a tooltip on hover", async ({ page }, info) => {
  test.skip(info.project.name === "mobile", "tooltips are for mouse and keyboard");
  await openChat(page);
  // (The panel triggers peek their panel on hover instead.)
  await page.locator('[data-tip="Switch bot or thread"]').hover();
  const tip = page.getByRole("tooltip");
  await expect(tip).toBeVisible();
  await expect(tip).toContainText("Switch bot or thread");
  await page.mouse.move(700, 450);
  await expect(tip).toBeHidden();
});

test("sheets can be swiped away on a phone", async ({ page }, info) => {
  test.skip(info.project.name !== "mobile", "touch gesture");
  await openChat(page);
  // A side sheet: drag it back toward its edge.
  await page.getByRole("button", { name: "Inbox", exact: true }).click();
  const inbox = page.getByRole("dialog", { name: /Inbox/ });
  await expect(inbox).toBeVisible();
  const ib = await inbox.boundingBox();
  if (!ib) throw new Error("inbox sheet not laid out");
  await swipe(page, { x: ib.x + 60, y: ib.y + ib.height / 2 }, { x: ib.x + 260, y: ib.y + ib.height / 2 });
  await expect(inbox).toBeHidden();

  // A bottom sheet: drag it down.
  await page.getByRole("button", { name: "Session panel", exact: true }).click();
  await page.getByRole("dialog", { name: "Session" }).getByRole("button", { name: /Configure \/goal/ }).click();
  const sheet = page.locator(".hespa-dialog-sheet[data-state='open']");
  await expect(sheet).toBeVisible();
  const sb = await sheet.boundingBox();
  if (!sb) throw new Error("bottom sheet not laid out");
  await swipe(page, { x: sb.x + sb.width / 2, y: sb.y + 12 }, { x: sb.x + sb.width / 2, y: sb.y + 300 });
  await expect(sheet).toBeHidden();
});
