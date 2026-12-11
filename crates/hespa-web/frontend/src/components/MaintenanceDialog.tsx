import { useState } from "react";
import { Database, LoaderCircle, Play, RefreshCw, ScanSearch } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { formatDateTime } from "@/lib/format";
import { formatSize, maintenanceSummary, retentionDays } from "@/lib/maintenance";
import { useHespa } from "@/lib/store";
import type { MaintenanceReport } from "@/lib/types";

function SectionTitle({ children }: { children: React.ReactNode }) {
  return (
    <h3 className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">{children}</h3>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex min-w-0 items-baseline gap-3 text-xs">
      <span className="w-36 shrink-0 text-muted-foreground">{label}</span>
      <span className="min-w-0 break-words text-foreground">{children}</span>
    </div>
  );
}

function ReportBlock({ report }: { report: MaintenanceReport }) {
  return (
    <div className="space-y-1.5">
      <Row label="When">
        {formatDateTime(report.finished_at)}{" "}
        <Badge variant="outline">{report.trigger === "manual" ? "manual" : "scheduled"}</Badge>
      </Row>
      <Row label="Result">{maintenanceSummary(report)}</Row>
      {report.sessions_pruned > 0 && <Row label="Archived threads">{report.sessions_pruned} pruned</Row>}
      {(report.errors ?? []).map((err) => (
        <p key={err} className="text-xs text-destructive">
          {err}
        </p>
      ))}
    </div>
  );
}

/** `/maintenance`: retention settings, the last run, database size; run now / dry run / vacuum. */
export function MaintenanceDialog() {
  const { maintenance } = useHespa();
  const { maintenanceOpen, setMaintenanceOpen, status, busy, refresh, run } = maintenance;
  const [confirmVacuum, setConfirmVacuum] = useState(false);
  const running = busy || !!status?.running;
  const cfg = status?.config;
  const dryRun = status?.report?.dry_run ? status.report : null;

  return (
    <Dialog
      open={maintenanceOpen}
      onOpenChange={(open) => {
        setMaintenanceOpen(open);
        if (!open) setConfirmVacuum(false);
      }}
    >
      <DialogContent className="max-w-2xl grid-cols-[minmax(0,1fr)]">
        <DialogHeader>
          <DialogTitle>Maintenance &amp; retention</DialogTitle>
          <DialogDescription>
            Runs daily: prunes old data per <code className="font-mono">[retention]</code> in config.toml and compacts
            the database. Conversation history is kept unless you opt in; files in bot workspaces are never deleted.
          </DialogDescription>
        </DialogHeader>
        {!status ? (
          <p className="rounded-lg border border-border px-3 py-6 text-center text-xs text-muted-foreground">
            Loading…
          </p>
        ) : (
          <div className="max-h-[60vh] space-y-4 overflow-y-auto">
            <section className="space-y-1.5">
              <SectionTitle>Database</SectionTitle>
              <Row label="Size">
                hespa.db {formatSize(status.db_size_bytes)}
                {status.db_free_bytes > 0 && ` · ${formatSize(status.db_free_bytes)} free`}
                {status.incremental_vacuum ? " · incremental vacuum" : " · freed pages are reused"}
              </Row>
              <Row label="Schedule">
                {!cfg?.enabled
                  ? "off ([retention] enabled = false)"
                  : status.next_run_at
                    ? `daily · next ${formatDateTime(status.next_run_at)}`
                    : "daily"}
              </Row>
            </section>
            <section className="space-y-1.5">
              <SectionTitle>Last run</SectionTitle>
              {status.last_run ? (
                <ReportBlock report={status.last_run} />
              ) : (
                <p className="text-xs text-muted-foreground">None yet.</p>
              )}
            </section>
            {dryRun && (
              <section className="space-y-1.5">
                <SectionTitle>Dry run</SectionTitle>
                <ReportBlock report={dryRun} />
              </section>
            )}
            {cfg && (
              <section className="space-y-1.5">
                <SectionTitle>Retention (0 = keep)</SectionTitle>
                <Row label="Archived threads">{cfg.archived_history_days === 0 ? "history kept (opt-in: archived_history_days)" : `history after ${retentionDays(cfg.archived_history_days)} idle`}</Row>
                <Row label="Read Inbox items">{retentionDays(cfg.read_inbox_days)}</Row>
                <Row label="Dispatch queue">{retentionDays(cfg.finished_queue_days)}</Row>
                <Row label="Audit trail">{retentionDays(cfg.audit_days)}</Row>
                <Row label="Channel media">{retentionDays(cfg.media_days)}</Row>
              </section>
            )}
            {confirmVacuum && (
              <p className="rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-400">
                A full vacuum rewrites the whole database file and switches it to incremental vacuum. Other requests
                wait while it runs (usually a few seconds).
              </p>
            )}
          </div>
        )}
        <DialogFooter className="flex-wrap gap-2">
          <Button variant="ghost" onClick={refresh} disabled={running}>
            <RefreshCw className="h-3.5 w-3.5" />
            Refresh
          </Button>
          <Button
            variant="outline"
            disabled={running || !status}
            onClick={() => {
              if (confirmVacuum) {
                setConfirmVacuum(false);
                run({ vacuum: true });
              } else {
                setConfirmVacuum(true);
              }
            }}
          >
            <Database className="h-3.5 w-3.5" />
            {confirmVacuum ? "Confirm full vacuum" : "Full vacuum"}
          </Button>
          <Button variant="outline" disabled={running || !status} onClick={() => run({ dryRun: true })}>
            <ScanSearch className="h-3.5 w-3.5" />
            Dry run
          </Button>
          <Button disabled={running || !status} onClick={() => run({})}>
            {running ? <LoaderCircle className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
            Run now
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
