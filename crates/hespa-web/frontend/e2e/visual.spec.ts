// Visual smoke for the main Web PWA views and dialogs on a `--demo` daemon (seeded bots,
// threads, Kanban cards, Needs-You items, memory, a routine, Inbox items and a knowledge
// vault), in dark and light, on the desktop and mobile projects.
//
// Not a pixel-diff suite: fonts and anti-aliasing differ between macOS and the Linux CI
// runner, so pixel baselines would be noise. Instead every view is checked for layout
// regressions that screenshots used to catch by eye, and a full screenshot of each view is
// attached to the HTML report (`playwright-report/`) for review:
//
// - the view settles (its loading placeholder goes away),
// - nothing overflows the viewport horizontally (toolbars wrap instead of clipping),
// - every visible form control has an accessible name,
// - no uncaught page errors (the `pageErrors` fixture).

import type { Page, TestInfo, WebSocketRoute } from "@playwright/test";
import { expect, test } from "./fixtures";

test.use({ hespaDemo: true });

type Theme = "dark" | "light";

/** Path, a heading/landmark that proves the view rendered, and a label for the report. */
const VIEWS: { name: string; path: string; ready: (page: Page) => Promise<void> }[] = [
  {
    name: "chat",
    path: "/b/claude-dev",
    ready: (page) => expect(page.getByRole("textbox", { name: /^Message claude-dev/ })).toBeVisible(),
  },
  { name: "needs-you", path: "/needs", ready: (page) => expect(page.getByText(/Blocking an agent/i)).toBeVisible() },
  { name: "mission-control", path: "/running", ready: (page) => expect(page.getByText(/^Turns/)).toBeVisible() },
  { name: "kanban", path: "/kanban", ready: (page) => expect(page.getByText("Limiter middleware").first()).toBeVisible() },
  { name: "playbooks", path: "/playbooks", ready: (page) => expect(page.getByText("No AI Playbooks yet")).toBeVisible() },
  { name: "memory", path: "/memory", ready: (page) => expect(page.getByLabel("Recall query")).toBeVisible() },
  { name: "routines", path: "/jobs", ready: (page) => expect(page.getByRole("tab", { name: /Routines/ })).toBeVisible() },
  { name: "hooks", path: "/hooks", ready: (page) => expect(page.getByText("configured hooks")).toBeVisible() },
  { name: "library", path: "/library", ready: (page) => expect(page.getByLabel("Assign to bot:")).toBeVisible() },
  { name: "knowledge", path: "/knowledge", ready: (page) => expect(page.getByLabel("Search knowledge docs")).toBeVisible() },
  { name: "audit", path: "/audit", ready: (page) => expect(page.getByLabel("Filter audit entries")).toBeVisible() },
  { name: "quota", path: "/quota", ready: (page) => expect(page.getByText("Engine limits")).toBeVisible() },
];

async function useTheme(page: Page, theme: Theme): Promise<void> {
  await page.addInitScript((t) => {
    window.localStorage.setItem("hespa-theme", t);
    // The demo daemon already has bots; never show the first-run wizard.
    window.localStorage.setItem("hespa_onboarding_dismissed", "1");
  }, theme);
}

/**
 * Controls cut off at the right edge: past the viewport, or past their nearest clipping
 * ancestor. Deliberate horizontal scrollers (`overflow-x-auto` / `overflow-auto`, e.g. the
 * Kanban board or the composer's chip row) are exempt; anything else that sticks out
 * means a toolbar that should wrap.
 */
function horizontalOverflow(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const vw = document.documentElement.clientWidth;
    const intentionalScroller = (el: Element): boolean =>
      /(^|\s)overflow-(x-)?auto(\s|$)/.test(el.getAttribute("class") ?? "");
    const out: string[] = [];
    if (document.documentElement.scrollWidth > vw + 1) {
      out.push(`document scrollWidth ${document.documentElement.scrollWidth} > ${vw}`);
    }
    for (const el of Array.from(document.querySelectorAll(
        [
          "main button, main input, main select, main a[href]",
          ...["button", "input", "select", "a[href]"].map((t) => `[data-edge-panel][data-state="open"] ${t}`),
        ].join(", ")
      ))) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) continue;
      let limit = vw;
      let exempt = false;
      for (let cur = el.parentElement; cur && cur !== document.body; cur = cur.parentElement) {
        if (getComputedStyle(cur).overflowX === "visible") continue;
        if (intentionalScroller(cur)) exempt = true;
        else limit = Math.min(limit, cur.getBoundingClientRect().right);
        break;
      }
      if (!exempt && r.right > limit + 1) {
        const label = (el.textContent || el.getAttribute("aria-label") || "").trim().slice(0, 40);
        out.push(`${el.tagName.toLowerCase()} "${label}" right=${Math.round(r.right)} > ${Math.round(limit)}`);
      }
    }
    return out;
  });
}

/** Visible inputs / selects / textareas without an accessible name (placeholder alone does not count). */
function unlabeledControls(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    for (const el of Array.from(document.querySelectorAll<HTMLElement>(
        "main input, main select, main textarea, " +
          ["input", "select", "textarea"].map((t) => `[data-edge-panel][data-state="open"] ${t}`).join(", ")
      ))) {
      if ((el as HTMLInputElement).type === "hidden" || el.offsetParent === null) continue;
      const named =
        el.getAttribute("aria-label") ||
        el.getAttribute("aria-labelledby") ||
        el.getAttribute("title") ||
        el.closest("label") ||
        (el.id && document.querySelector(`label[for="${CSS.escape(el.id)}"]`));
      if (!named) out.push(`${el.tagName.toLowerCase()} placeholder="${el.getAttribute("placeholder") ?? ""}"`);
    }
    return out;
  });
}

async function attachScreenshot(page: Page, testInfo: TestInfo, name: string): Promise<void> {
  await testInfo.attach(name, { body: await page.screenshot(), contentType: "image/png" });
}

for (const theme of ["dark", "light"] as const) {
  test(`main views render cleanly (${theme})`, async ({ page }, testInfo) => {
    await useTheme(page, theme);
    // Demo data is seeded right after the daemon starts listening; the first view (chat)
    // waits for the seeded bot's composer.
    for (const view of VIEWS) {
      await test.step(view.name, async () => {
        await page.goto(view.path);
        await expect(page.locator("html")).toHaveClass(new RegExp(theme === "dark" ? "\\bdark\\b" : "^(?!.*\\bdark\\b)"));
        await view.ready(page);
        await expect(page.getByRole("status").filter({ hasText: /^Loading/ })).toHaveCount(0);
        await attachScreenshot(page, testInfo, `${view.name}-${theme}.png`);
        expect(await horizontalOverflow(page), `${view.name}: horizontal overflow`).toEqual([]);
        expect(await unlabeledControls(page), `${view.name}: unlabeled form controls`).toEqual([]);
      });
    }
  });
}

/** Dialogs and overlays: opened by URL or from the command palette. */
const DIALOGS: { name: string; title: RegExp; open: (page: Page) => Promise<void> }[] = [
  { name: "inbox", title: /^Inbox, Pairing/, open: (page) => page.goto("/inbox").then(() => undefined) },
  { name: "channels", title: /^Channels$/, open: (page) => page.goto("/channels").then(() => undefined) },
  { name: "devices", title: /^Devices & notifications$/, open: (page) => page.goto("/settings").then(() => undefined) },
  { name: "identity", title: /^Linked identities$/, open: (page) => fromPalette(page, "Linked Chat Identities") },
  { name: "shortcuts", title: /Keyboard shortcuts/i, open: (page) => fromPalette(page, "Keyboard Shortcuts") },
];

async function fromPalette(page: Page, item: string): Promise<void> {
  await page.goto("/b/claude-dev");
  await expect(page.getByRole("textbox", { name: /^Message claude-dev/ })).toBeVisible();
  await page.keyboard.press("Control+k");
  const palette = page.getByRole("dialog", { name: "Command Palette" });
  await expect(palette).toBeVisible();
  await page.keyboard.type(item);
  await palette.getByRole("option", { name: item }).first().click();
}

/** Waits for finite enter animations (sheets slide, dialogs pop) so geometry is final. */
function animationsSettled(page: Page): Promise<unknown> {
  return page.evaluate(() =>
    Promise.all(
      document
        .getAnimations()
        .filter((a) => Number.isFinite(Number(a.effect?.getComputedTiming().endTime)))
        .map((a) => a.finished.catch(() => undefined))
    )
  );
}

/** Controls inside `dialog` without an accessible name, and whether it sticks out of the viewport. */
function dialogProblems(page: Page, title: RegExp): Promise<string[]> {
  return page.evaluate((source) => {
    const re = new RegExp(source);
    const out: string[] = [];
    const vw = document.documentElement.clientWidth;
    const dialog = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]')).find((d) => {
      const id = d.getAttribute("aria-labelledby");
      const label = (id && document.getElementById(id)?.textContent) || d.getAttribute("aria-label") || "";
      return re.test(label.trim());
    });
    if (!dialog) return ["dialog not found"];
    const r = dialog.getBoundingClientRect();
    if (r.left < -1 || r.right > vw + 1) out.push(`dialog spans ${Math.round(r.left)}..${Math.round(r.right)} > ${vw}`);
    for (const el of Array.from(dialog.querySelectorAll<HTMLElement>("input, select, textarea"))) {
      if ((el as HTMLInputElement).type === "hidden" || el.offsetParent === null) continue;
      const named =
        el.getAttribute("aria-label") ||
        el.getAttribute("aria-labelledby") ||
        el.getAttribute("title") ||
        el.closest("label") ||
        (el.id && document.querySelector(`label[for="${CSS.escape(el.id)}"]`));
      if (!named) out.push(`${el.tagName.toLowerCase()} placeholder="${el.getAttribute("placeholder") ?? ""}"`);
    }
    return out;
  }, title.source);
}

for (const theme of ["dark", "light"] as const) {
  test(`dialogs render cleanly (${theme})`, async ({ page }, testInfo) => {
    await useTheme(page, theme);
    for (const d of DIALOGS) {
      await test.step(d.name, async () => {
        await d.open(page);
        await expect(page.getByRole("dialog", { name: d.title })).toBeVisible();
        await animationsSettled(page);
        await attachScreenshot(page, testInfo, `dialog-${d.name}-${theme}.png`);
        expect(await dialogProblems(page, d.title), `${d.name}: dialog problems`).toEqual([]);
        await page.keyboard.press("Escape");
        await expect(page.getByRole("dialog", { name: d.title })).toBeHidden();
      });
    }
  });
}

test("knowledge: vault notes open read-only next to shared docs", async ({ page }) => {
  await useTheme(page, "dark");
  await page.goto("/knowledge");
  // Areas open in the right panel, next to the chat.
  const main = page.getByRole("dialog", { name: "Docs", exact: true });
  await expect(main.getByText("api-conventions")).toBeVisible();
  // Vault notes are listed without the `vault:` prefix.
  const note = main.getByRole("button", { name: /Projects\/Rate limiter\.md/ });
  await expect(note).toBeVisible();
  await note.click();
  const content = main.getByLabel("Document content");
  await expect(content).toHaveValue(/Token bucket per API key/);
  await expect(content).toHaveAttribute("readonly", "");
  await expect(main.getByRole("button", { name: "Save" })).toHaveCount(0);
  if ((page.viewportSize()?.width ?? 1440) < 768) {
    // Phones show the editor alone, with a way back to the list.
    await expect(note).toBeHidden();
    await main.getByRole("button", { name: "Back to docs" }).click();
    await expect(note).toBeVisible();
  }
});

test("keyboard focus is visible in view toolbars", async ({ page }) => {
  await useTheme(page, "dark");
  await page.goto("/memory");
  const query = page.getByLabel("Recall query");
  await expect(query).toBeVisible();
  // Let the list settle first so no re-render moves focus mid-way.
  await expect(page.getByText("eu-central-1").first()).toBeVisible();
  await query.focus();
  // Tab from the recall query through the as-of field (several stops) to the Recall button.
  for (let i = 0; i < 30; i++) {
    await page.keyboard.press("Tab");
    const isRecall = await page.evaluate(() => document.activeElement?.textContent?.trim() === "Recall");
    if (isRecall) break;
  }
  const recall = page.getByRole("button", { name: "Recall", exact: true });
  await expect(recall).toBeFocused();
  const ring = await recall.evaluate((el) => {
    const cs = getComputedStyle(el);
    return { outline: cs.outlineStyle !== "none" && parseFloat(cs.outlineWidth) > 0, shadow: cs.boxShadow !== "none" };
  });
  expect(ring.outline || ring.shadow, "focused button shows a focus ring").toBe(true);
});

test("a memory fact links to the message it was learned in", async ({ page }) => {
  await useTheme(page, "dark");
  await page.goto("/memory");
  const source = page.getByTestId("memory-fact-source").first();
  await expect(source).toBeVisible();
  await expect(source).toContainText(/from .+ · #1/);
  await source.click();
  await expect(page).toHaveURL(/#seq-1$/);
  await expect(page.getByRole("textbox", { name: /^Message claude-dev/ })).toBeVisible();
});

test("losing the daemon connection shows a banner until it reconnects", async ({ page }) => {
  await useTheme(page, "dark");
  // Proxy the page's WebSocket so the test can drop it and hold off the reconnect.
  let current: WebSocketRoute | null = null;
  let refuse = false;
  await page.routeWebSocket(/\/ws$/, (ws) => {
    if (refuse) {
      void ws.close({ code: 1006, reason: "test: daemon unreachable" });
      return;
    }
    current = ws;
    ws.connectToServer();
  });

  await page.goto("/audit");
  await expect(page.getByLabel("Filter audit entries")).toBeVisible();
  const banner = page.getByRole("status").filter({ hasText: /Hespa daemon/ });
  await expect(banner).toHaveCount(0);

  refuse = true;
  await current!.close({ code: 1001, reason: "test: drop" });
  await expect(banner).toBeVisible();
  await expect(banner).toContainText("reconnecting");
  // The view keeps its last data while offline.
  await expect(page.getByLabel("Filter audit entries")).toBeVisible();

  refuse = false;
  await expect(banner).toBeHidden({ timeout: 20_000 });
});
