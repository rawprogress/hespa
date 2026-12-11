// Memory view against a replay daemon: remember a fact, stemmed recall, review,
// Markdown export and permanent deletion (`forget --hard`).

import { readFile } from "node:fs/promises";
import { expect, test } from "./fixtures";
import { areaPanel, onboardBot, openView } from "./helpers";

const BOT = "e2e-bot";

test("memory: remember, stemmed recall, review, export and permanent delete", async ({ page, hespa }) => {
  await onboardBot(page, hespa, BOT);
  await openView(page, "Memory");
  const list = areaPanel(page, "Memory");
  await expect(page.getByText("No memory facts yet")).toBeVisible();

  // Remember a shared, confirmed fact.
  // The toolbar button (the empty state repeats it).
  await page.getByRole("button", { name: "Remember Fact" }).first().click();
  const dialog = page.getByRole("dialog", { name: "Remember Semantic Fact" });
  await dialog.getByLabel("Subject").fill("deploy");
  await dialog.getByLabel("Predicate").fill("target_region");
  await dialog.getByLabel("Object").fill("eu-central-1");
  await dialog.getByRole("button", { name: "Save Fact" }).click();
  await expect(dialog).toBeHidden();
  await expect(list.getByText("eu-central-1")).toBeVisible();

  // Recall is stemmed and case-folded: "Deployments" finds "deploy".
  await page.getByPlaceholder("Search remembered facts…").fill("Deployments");
  await page.getByRole("button", { name: "Recall", exact: true }).click();
  await expect(page.getByRole("button", { name: "Clear" })).toBeVisible();
  await expect(page.getByText("No matching facts recalled")).toBeHidden();
  await expect(list.getByText("target_region", { exact: true })).toBeVisible();

  // A fresh confirmed fact gives the review nothing to flag.
  await page.getByRole("button", { name: "Review" }).click();
  await expect(page.getByText(/Memory review · 0 to check of 1 active facts/)).toBeVisible();
  await expect(page.getByText("Nothing to review")).toBeVisible();
  await page.getByRole("button", { name: "Clear" }).click();
  await expect(list.getByText("eu-central-1")).toBeVisible();

  // Markdown export downloads a file with the fact.
  await page.getByRole("button", { name: "Export" }).click();
  const downloadPromise = page.waitForEvent("download");
  await page.getByRole("button", { name: "Markdown (readable)" }).click();
  const download = await downloadPromise;
  expect(download.suggestedFilename()).toMatch(/^hespa-memory-.*\.md$/);
  const exported = await readFile(await download.path(), "utf8");
  expect(exported).toContain("deploy");
  expect(exported).toContain("eu-central-1");

  // Permanent delete asks first, then removes the fact with its history.
  await list.getByRole("button", { name: "Delete permanently" }).click();
  const confirm = page.getByRole("dialog", { name: "Delete permanently?" });
  await expect(confirm.getByText("eu-central-1")).toBeVisible();
  await confirm.getByRole("button", { name: "Delete permanently" }).click();
  await expect(confirm).toBeHidden();
  await expect(page.getByText("No memory facts yet")).toBeVisible();
  await expect(page.getByRole("status").filter({ hasText: "Permanently deleted 1 memory fact" })).toBeVisible();
});
