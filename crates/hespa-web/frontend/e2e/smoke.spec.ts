// Smoke flows through the Web PWA against a real daemon replaying
// crates/hespa-engine/fixtures/replay/e2e.json. Each test starts from an empty
// data dir (see fixtures.ts), so every flow begins at the onboarding wizard.

import { readFile } from "node:fs/promises";
import path from "node:path";
import { expect, test } from "./fixtures";
import { onboardBot, openMainThread, openView, sendPrompt } from "./helpers";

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
