// Smoke flows through the Web PWA against a real daemon replaying
// crates/hespa-engine/fixtures/replay/e2e.json. Each test starts from an empty
// data dir (see fixtures.ts), so every flow begins at the onboarding wizard.

import { readFile } from "node:fs/promises";
import path from "node:path";
import { expect, test } from "./fixtures";
import { composer, onboardBot, openMainThread, openView, sendPrompt } from "./helpers";

const BOT = "e2e-bot";

test("onboarding → approve an Edit permission → diff and reply", async ({ page, hespa }) => {
  await onboardBot(page, hespa, BOT);

  await sendPrompt(page, BOT, "Please edit the greeting");
  const main = page.getByRole("main");
  await expect(main.getByText("I'll update the greeting in")).toBeVisible();

  // The prompt previews the edit as a diff before anything is written.
  const prompt = main.getByRole("region", { name: "Permission required: Edit" });
  await expect(prompt).toBeVisible();
  await expect(prompt.locator('[data-diff="del"]')).toHaveText(/"Hello"$/);
  await expect(prompt.locator('[data-diff="add"]')).toHaveText(/"Hello, Hespa"$/);
  await prompt.getByRole("button", { name: "Allow once" }).click();
  await expect(prompt).toBeHidden();

  await expect(main.getByText('Done: the greeting now reads "Hello, Hespa".')).toBeVisible();

  // The approved Edit tool call expands to the same old/new diff.
  await main.getByRole("button", { name: "Edit src/greet.rs" }).click();
  const diff = main.getByTestId("diff-block");
  await expect(diff).toBeVisible();
  await expect(diff.locator('[data-diff="del"]')).toHaveText(/"Hello"$/);
  await expect(diff.locator('[data-diff="add"]')).toHaveText(/"Hello, Hespa"$/);

  // The replay engine really wrote the file into the bot's workspace.
  const greet = await readFile(path.join(hespa.workspace, "src", "greet.rs"), "utf8");
  expect(greet).toContain('"Hello, Hespa"');
});

test("Write and Codex file changes render as diffs; message actions fork, rewind and edit", async ({
  page,
  hespa,
}) => {
  await onboardBot(page, hespa, BOT);

  await sendPrompt(page, BOT, "Please write the notes");
  const main = page.getByRole("main");
  await expect(main.getByText("Wrote the notes and patched the library.")).toBeVisible();

  // Write: the whole new file as added lines, labelled from the tool result.
  const write = main.getByRole("button", { name: /^Write notes\/todo\.md/ });
  await expect(write.getByTestId("tool-diff-stat")).toHaveText("+2 -0");
  await write.click();
  await expect(main.getByText("notes/todo.md · new file")).toBeVisible();
  await expect(main.locator('[data-diff="add"]').filter({ hasText: "- ship diffs" })).toBeVisible();

  // Codex file_change: one diff per file.
  await main.getByRole("button", { name: /^file_change/ }).click();
  await expect(main.getByText("docs/new.md · new file")).toBeVisible();
  await expect(main.locator('[data-diff="del"]').filter({ hasText: "fn b() {}" })).toBeVisible();
  await expect(main.locator('[data-diff="add"]').filter({ hasText: "fn c() {}" })).toBeVisible();

  // Edit & resend puts the newest own message back into the composer.
  const userMsg = main.getByText("Please write the notes", { exact: true });
  await userMsg.hover();
  await main.getByRole("button", { name: "Edit & resend" }).click();
  await expect(composer(page, BOT)).toHaveValue("Please write the notes");
  await composer(page, BOT).fill("");

  // Rewind files to here: this workspace is no Git repository, so there is no checkpoint.
  await userMsg.hover();
  await main.getByRole("button", { name: "Rewind files to here" }).first().click();
  await expect(page.getByText(/No checkpoint after #\d+/)).toBeVisible();

  // Fork from here opens a new thread holding the conversation up to that message.
  await userMsg.hover();
  await main.getByRole("button", { name: "Fork from here" }).first().click();
  await expect(page.getByText(/Opened fork "Fork of .* at #\d+"/)).toBeVisible();
  await expect(main.getByText(/Forked from `.*` at message #\d+/)).toBeVisible();
  await expect(main.getByText("Please write the notes", { exact: true })).toBeVisible();
  await expect(main.getByText("Wrote the notes and patched the library.")).toBeHidden();
});

test("kanban: create a task card from the UI", async ({ page, hespa }) => {
  await onboardBot(page, hespa, BOT);

  await openView(page, "Kanban");
  await expect(page).toHaveURL(/\/kanban$/);
  const todo = page.getByTestId("kanban-column-todo");
  await expect(todo).toBeVisible();
  await expect(page.getByText("0 tasks")).toBeVisible();

  await page.getByRole("button", { name: "New Task" }).click();
  const dialog = page.getByRole("dialog", { name: "New Kanban Task" });
  await dialog.getByLabel("Title").fill("Write the e2e smoke suite");
  await dialog.getByPlaceholder("Acceptance criteria, edge cases, or references…").fill("Runs on desktop and mobile.");
  await dialog.getByRole("button", { name: "Create Task" }).click();
  await expect(dialog).toBeHidden();

  await expect(todo.getByText("Write the e2e smoke suite")).toBeVisible();
  await expect(todo.getByText("Runs on desktop and mobile.")).toBeVisible();
  await expect(page.getByText("1 tasks")).toBeVisible();

  // The card survives a reload (it lives in the daemon, not the page).
  await page.reload();
  await expect(page.getByTestId("kanban-column-todo").getByText("Write the e2e smoke suite")).toBeVisible();

  // With a mouse, a card can be dragged onto another column (touch uses the details dialog).
  if (test.info().project.name === "desktop") {
    const card = page.getByTestId("kanban-column-todo").getByText("Write the e2e smoke suite");
    const ready = page.getByTestId("kanban-column-ready");
    const from = await card.boundingBox();
    const to = await ready.boundingBox();
    if (!from || !to) throw new Error("kanban card or column not laid out");
    await page.mouse.move(from.x + 10, from.y + 5);
    await page.mouse.down();
    await page.mouse.move(from.x + 30, from.y + 15, { steps: 3 });
    await page.mouse.move(to.x + to.width / 2, to.y + 120, { steps: 8 });
    await page.mouse.up();
    await expect(ready.getByText("Write the e2e smoke suite")).toBeVisible();
    await expect(page.getByRole("dialog", { name: /Write the e2e smoke suite/ })).toHaveCount(0);
    await page.reload();
    await expect(page.getByTestId("kanban-column-ready").getByText("Write the e2e smoke suite")).toBeVisible();
  }
});

test("needs you: answer a question from the queue", async ({ page, hespa }) => {
  await onboardBot(page, hespa, BOT);

  await sendPrompt(page, BOT, "ask me which database");
  await expect(page.getByRole("main").getByRole("region", { name: "Question" })).toBeVisible();

  await openView(page, "Needs you");
  await expect(page).toHaveURL(/\/needs$/);
  await expect(page.getByText("1 waiting")).toBeVisible();
  const blocking = page.getByRole("region", { name: "Blocking an agent" });
  const question = blocking.getByRole("region", { name: "Question" });
  await expect(question.getByText("Which database should I use?")).toBeVisible();
  await question.getByRole("radio", { name: /^Postgres/ }).check();
  await question.getByRole("button", { name: "Submit answer" }).click();

  await expect(page.getByText("Nothing needs you")).toBeVisible();

  await openMainThread(page, BOT);
  await expect(page.getByRole("main").getByText("Going with Postgres.")).toBeVisible();
});

test("needs you: approve a plan review from the queue", async ({ page, hespa }) => {
  await onboardBot(page, hespa, BOT);

  await sendPrompt(page, BOT, "plan the work");
  await expect(page.getByRole("main").getByRole("region", { name: "Plan review" })).toBeVisible();

  await openView(page, "Needs you");
  const review = page.getByRole("region", { name: "Blocking an agent" }).getByRole("region", { name: "Plan review" });
  await expect(review.getByText("Add the")).toBeVisible();
  await review.getByRole("button", { name: "Approve, review edits manually" }).click();

  await expect(page.getByText("Nothing needs you")).toBeVisible();

  await openMainThread(page, BOT);
  await expect(page.getByRole("main").getByText("Plan approved, starting with the schema.")).toBeVisible();
});
