import { describe, expect, it } from "vitest";
import { missionTotal, normalizeMission, shippingChecksLabel, shippingCiRound } from "./cockpit";

describe("Mission Control awaiting-CI rows", () => {
  it("normalizes partial ship state from the daemon and counts the rows", () => {
    const mission = normalizeMission({
      shipping: [
        {
          task_id: "t1",
          board: "default",
          title: "Add OAuth login",
          pr_url: "https://example.com/acme/app/pull/42",
          ship: { pr_number: 42, ci: "failing", failing_checks: ["test", "lint"], ci_fix_rounds: 1 },
          updated_at: "2026-12-10T08:00:00Z",
        },
      ],
    });
    expect(mission).not.toBeNull();
    if (!mission) return;
    const row = mission.shipping[0];
    expect(row.bot_name).toBe("");
    expect(row.ship.pending_checks).toEqual([]);
    expect(row.ship.merge).toBe("none");
    expect(shippingCiRound(row)).toBe(2);
    expect(shippingChecksLabel(row)).toBe("failing: test, lint");
    expect(missionTotal(mission)).toBe(1);
  });

  it("treats snapshots from older daemons as having no awaiting-CI rows", () => {
    const mission = normalizeMission({ turns: [] });
    expect(mission?.shipping).toEqual([]);
  });

  it("labels pending and passing checks", () => {
    const base = normalizeMission({
      shipping: [{ task_id: "t", board: "b", title: "x", ship: { ci: "pending", pending_checks: ["a", "b"] }, updated_at: "" }],
    });
    const row = base?.shipping[0];
    expect(row && shippingChecksLabel(row)).toBe("pending (2)");
    if (row) expect(shippingChecksLabel({ ...row, ship: { ...row.ship, ci: "passing" } })).toBe("passing");
  });
});
