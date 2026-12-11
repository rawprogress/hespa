import { useCallback, useMemo, useRef, useState } from "react";
import type { ClientFrame, MaintenanceReport, MaintenanceStatus, ServerFrame } from "./types";

type SendFrame = (frame: ClientFrame, opts?: { silent?: boolean }) => boolean;
type ShowToast = (text: string, ok?: boolean) => void;

/** `1.5 KiB`, `48.0 MiB` (same units as the TUI and CLI). */
export function formatSize(bytes: number): string {
  if (!bytes || bytes < 1024) return `${Math.max(0, bytes || 0)} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let value = bytes / 1024;
  let unit = units[0];
  for (const next of units.slice(1)) {
    if (value < 1024) break;
    value /= 1024;
    unit = next;
  }
  return value >= 100 ? `${value.toFixed(0)} ${unit}` : `${value.toFixed(1)} ${unit}`;
}

/** `90 days` or `kept` for a retention age of 0. */
export function retentionDays(days: number): string {
  return days === 0 ? "kept" : `${days} days`;
}

/** Freed database pages plus deleted media. */
export function reclaimedBytes(r: MaintenanceReport): number {
  return (r.db_bytes_freed ?? 0) + (r.media_bytes_deleted ?? 0);
}

/** One line like `deleted 12 events, 3 audit entries; 2.0 MiB reclaimed` (mirrors the daemon). */
export function maintenanceSummary(r: MaintenanceReport): string {
  const parts: string[] = [];
  const counts: [number, string][] = [
    [r.events_deleted, "events"],
    [r.search_rows_deleted, "search rows"],
    [r.checkpoints_deleted, "checkpoints"],
    [r.deliverables_deleted, "deliverable links"],
    [r.inbox_items_deleted, "Inbox items"],
    [r.queue_rows_deleted, "queue rows"],
    [r.audit_rows_deleted, "audit entries"],
    [r.media_files_deleted, "media files"],
  ];
  for (const [n, what] of counts) if (n > 0) parts.push(`${n} ${what}`);
  const body = parts.length === 0 ? "nothing to prune" : `${r.dry_run ? "would delete" : "deleted"} ${parts.join(", ")}`;
  const reclaimed = reclaimedBytes(r);
  return reclaimed > 0 ? `${body}; ${r.dry_run ? "~" : ""}${formatSize(reclaimed)} reclaimed` : body;
}

export interface MaintenanceState {
  maintenanceOpen: boolean;
  setMaintenanceOpen: (open: boolean) => void;
  status: MaintenanceStatus | null;
  /** A run requested from this page is in flight. */
  busy: boolean;
  refresh: () => void;
  run: (opts: { dryRun?: boolean; vacuum?: boolean }) => void;
}

export interface MaintenanceInternals extends MaintenanceState {
  handleMaintenanceFrame: (msg: ServerFrame) => void;
}

export function useMaintenance(sendFrame: SendFrame, showToast: ShowToast): MaintenanceInternals {
  const [maintenanceOpen, setOpen] = useState(false);
  const [status, setStatus] = useState<MaintenanceStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const sendRef = useRef(sendFrame);
  sendRef.current = sendFrame;
  const toastRef = useRef(showToast);
  toastRef.current = showToast;

  const refresh = useCallback(() => {
    sendRef.current({ type: "get_maintenance_status" }, { silent: true });
  }, []);

  const setMaintenanceOpen = useCallback(
    (open: boolean) => {
      setOpen(open);
      if (open) refresh();
    },
    [refresh]
  );

  const run = useCallback(({ dryRun = false, vacuum = false }: { dryRun?: boolean; vacuum?: boolean }) => {
    if (sendRef.current({ type: "run_maintenance", dry_run: dryRun, vacuum })) setBusy(true);
  }, []);

  const handleMaintenanceFrame = useCallback((msg: ServerFrame) => {
    if (msg.type === "maintenance_status") {
      const next = msg.status;
      setStatus(next);
      if (next.report) {
        setBusy(false);
        const failed = next.report.errors?.length ?? 0;
        toastRef.current(
          `${next.report.dry_run ? "Dry run" : "Maintenance"}: ${maintenanceSummary(next.report)}${
            failed ? ` (${failed} step(s) failed)` : ""
          }`,
          failed === 0
        );
      }
    } else if (msg.type === "error" && msg.code === "maintenance_failed") {
      setBusy(false);
    }
  }, []);

  return useMemo(
    () => ({ maintenanceOpen, setMaintenanceOpen, status, busy, refresh, run, handleMaintenanceFrame }),
    [maintenanceOpen, setMaintenanceOpen, status, busy, refresh, run, handleMaintenanceFrame]
  );
}
