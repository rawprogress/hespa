import type { Locator, Page } from "@playwright/test";
import { expect, type HespaDaemon } from "./fixtures";

/** Tailwind `lg` breakpoint: below it the sidebar lives in a sheet behind a menu button. */
const LG_BREAKPOINT = 1024;

export function isNarrow(page: Page): boolean {
  return (page.viewportSize()?.width ?? LG_BREAKPOINT) < LG_BREAKPOINT;
}

/** The workspace sidebar, opening the mobile navigation sheet first when needed. */
export async function openSidebar(page: Page): Promise<Locator> {
  if (isNarrow(page)) {
    await page.getByRole("button", { name: "Open navigation" }).click();
    const sheet = page.getByRole("dialog", { name: "Workspace Navigation" });
    await expect(sheet).toBeVisible();
    return sheet;
  }
  return page.getByRole("complementary", { name: "Workspace navigation" });
}

/** Clicks a workspace view ("Kanban", "Needs you", …) in the sidebar. */
export async function openView(page: Page, name: string): Promise<void> {
  const sidebar = await openSidebar(page);
  await sidebar.getByRole("navigation", { name: "Workspace views" }).getByRole("button", { name, exact: true }).click();
  if (isNarrow(page)) {
    await expect(page.getByRole("dialog", { name: "Workspace Navigation" })).toBeHidden();
  }
}

/** Opens the (only) bot's main thread from the sidebar. */
export async function openMainThread(page: Page, bot: string): Promise<void> {
  const sidebar = await openSidebar(page);
  await sidebar.getByRole("button", { name: "Main", exact: true }).click();
  if (isNarrow(page)) {
    await expect(page.getByRole("dialog", { name: "Workspace Navigation" })).toBeHidden();
  }
  // The "<bot> / Main" heading only shows while a thread is empty; the composer is
  // what tells the chat view is up.
  await expect(page).toHaveURL(new RegExp(`/b/${bot}(/|$)`));
  await expect(composer(page, bot)).toBeVisible();
}

/**
 * Walks the first-run onboarding wizard and creates a bot with manual approvals in
 * the test's temp workspace. Ends on the bot's main thread.
 */
export async function onboardBot(page: Page, hespa: HespaDaemon, bot: string): Promise<void> {
  await page.goto("/");
  const wizard = page.getByRole("dialog");

  await expect(wizard.getByRole("heading", { name: "Welcome to Hespa · Engines & Theme" })).toBeVisible();
  // Replay mode reports every engine as installed and signed in.
  await expect(wizard.getByText("5 ready")).toBeVisible();
  await wizard.getByRole("button", { name: "Continue" }).click();

  await expect(wizard.getByRole("heading", { name: "Create Your First Bot" })).toBeVisible();
  await wizard.getByLabel("Bot Name").fill(bot);
  await wizard.getByLabel("Workspace Directory").fill(hespa.workspace);
  await wizard.getByLabel("Engine", { exact: true }).selectOption("claude_code");
  await expect(wizard.getByTestId("engine-readiness")).toHaveAttribute("data-readiness", "ready");
  // The default is autonomous, explained in plain words; the tests pick manual approvals.
  const perms = wizard.getByLabel(/^Permissions/);
  await expect(perms).toHaveValue("bypassPermissions");
  await expect(wizard.getByTestId("permission-description")).toContainText("without asking you");
  await perms.selectOption("manual");
  await expect(wizard.getByTestId("permission-description")).toContainText(
    "Asks you before every shell command"
  );
  await wizard.getByRole("button", { name: /Create Bot/ }).click();

  await expect(wizard.getByRole("heading", { name: "Ready-made Routines" })).toBeVisible();
  // The step only knows the bot exists once the daemon broadcast it.
  await expect(wizard.getByText("Waiting for the bot to be created")).toBeHidden();
  await wizard.getByRole("button", { name: "Finish" }).click();
  await expect(wizard).toBeHidden();

  await expect(page).toHaveURL(new RegExp(`/b/${bot}$`));
  await expect(page.getByRole("heading", { name: `${bot} / Main` })).toBeVisible();

  // The confirmation toast stays up, but it never covers toolbars or the composer.
  await expect(page.getByRole("status").filter({ hasText: `Created bot ${bot}` })).toBeVisible();
}

export function composer(page: Page, bot: string): Locator {
  return page.getByRole("textbox", { name: `Message ${bot} or type / for commands…` });
}

/**
 * Sends a prompt from the composer and waits for it to appear in the timeline. With
 * `echo: false` it only waits for the composer to clear: a long scripted turn can stream
 * past the prompt (and a virtualized timeline unmounts it) before the check runs.
 */
export async function sendPrompt(
  page: Page,
  bot: string,
  text: string,
  { echo = true }: { echo?: boolean } = {}
): Promise<void> {
  const box = composer(page, bot);
  await box.fill(text);
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect(box).toHaveValue("");
  if (echo) await expect(page.getByRole("main").getByText(text, { exact: true })).toBeVisible();
}
