import { describe, expect, it } from "vitest";
import { formatSize, maintenanceSummary, retentionDays } from "./maintenance";
import type { MaintenanceReport } from "./types";

const report = (over: Partial<MaintenanceReport> = {}): MaintenanceReport => ({
  started_at: "2026-12-11T03:00:00Z",
  finished_at: "2026-12-11T03:00:02Z",
  trigger: "scheduled",
  dry_run: false,
  sessions_pruned: 0,
  events_deleted: 0,
  search_rows_deleted: 0,
  checkpoints_deleted: 0,
  deliverables_deleted: 0,
  inbox_items_deleted: 0,
  queue_rows_deleted: 0,
  audit_rows_deleted: 0,
  media_files_deleted: 0,
  media_bytes_deleted: 0,
  db_bytes_freed: 0,
  db_size_bytes: 0,
  vacuumed: false,
  ...over,
});

describe("maintenance", () => {
  it("summarizes like the daemon", () => {
    expect(maintenanceSummary(report())).toBe("nothing to prune");
    expect(
      maintenanceSummary(report({ events_deleted: 12, audit_rows_deleted: 3, db_bytes_freed: 2 * 1024 * 1024 }))
    ).toBe("deleted 12 events, 3 audit entries; 2.0 MiB reclaimed");
    expect(maintenanceSummary(report({ dry_run: true, events_deleted: 1, db_bytes_freed: 2048 }))).toBe(
      "would delete 1 events; ~2.0 KiB reclaimed"
    );
  });

  it("formats sizes and retention ages", () => {
    expect(formatSize(512)).toBe("512 B");
    expect(formatSize(1536)).toBe("1.5 KiB");
    expect(formatSize(300 * 1024 * 1024)).toBe("300 MiB");
    expect(retentionDays(0)).toBe("kept");
    expect(retentionDays(90)).toBe("90 days");
  });
});
