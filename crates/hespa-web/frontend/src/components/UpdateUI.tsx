import { type ReactNode, useEffect, useMemo, useState } from "react";
import {
  Check,
  CircleArrowUp,
  Copy,
  ExternalLink,
  LoaderCircle,
  RefreshCw,
  RotateCw,
  Sparkles,
  TriangleAlert,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/controls";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { copyToClipboard, formatDateTime, handleMarkdownCopyClick } from "@/lib/format";
import { renderMarkdown } from "@/lib/markdown";
import { useHespa } from "@/lib/store";
import type { UpdateStatus } from "@/lib/types";
import {
  INSTALL_METHOD_HINTS,
  INSTALL_METHOD_LABELS,
  UPDATE_PHASE_LABELS,
  displayVersion,
  hasNewerRelease,
  isUpdateBusy,
} from "@/lib/update";
import { cn } from "@/lib/utils";

type PillKind = "update" | "busy" | "error";

function pillKind(st: UpdateStatus | null): PillKind | null {
  if (!st) return null;
  switch (st.phase) {
    case "available":
    case "ready":
      return hasNewerRelease(st) ? "update" : null;
    case "downloading":
    case "waiting_for_idle":
    case "applying":
      return "busy";
    case "error":
      // A failed background check (e.g. offline) stays silent; only surface failures
      // that block a known newer release.
      return hasNewerRelease(st) ? "error" : null;
    default:
      return null;
  }
}

function safeHttpUrl(url: string | null | undefined): string | null {
  if (!url) return null;
  return /^https?:\/\//i.test(url) ? url : null;
}

function relativeTime(iso: string | null | undefined): string {
  if (!iso) return "Never";
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return "Never";
  const secs = Math.max(0, Math.round((Date.now() - t) / 1000));
  if (secs < 45) return "Just now";
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins} min ago`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.round(hours / 24);
  if (days < 7) return `${days} ${days === 1 ? "day" : "days"} ago`;
  return formatDateTime(iso);
}

function ReleaseNotes({ markdown, url }: { markdown?: string | null; url?: string | null }) {
  const html = useMemo(() => (markdown?.trim() ? renderMarkdown(markdown) : ""), [markdown]);
  const href = safeHttpUrl(url);
  if (!html && !href) return null;
  return (
    <div className="flex flex-col gap-2">
      {html && (
        <div
          className="hespa-md hespa-md-compact max-h-[min(30dvh,260px)] overflow-y-auto rounded-lg border border-border bg-background/60 px-3.5 py-3"
          onClick={handleMarkdownCopyClick}
          dangerouslySetInnerHTML={{ __html: html }}
        />
      )}
      {href && (
        <a
          href={href}
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex w-fit items-center gap-1 text-xs text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
        >
          Open release page
          <ExternalLink className="h-3 w-3" />
        </a>
      )}
    </div>
  );
}

function CopyCommand({ command }: { command: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="flex items-stretch overflow-hidden rounded-md border border-border bg-background">
      <code className="min-w-0 flex-1 overflow-x-auto whitespace-nowrap px-3 py-2 font-mono text-[12px] text-foreground">
        {command}
      </code>
      <button
        type="button"
        onClick={async () => {
          if (await copyToClipboard(command)) {
            setCopied(true);
            window.setTimeout(() => setCopied(false), 1400);
          }
        }}
        aria-label={copied ? "Copied" : "Copy command"}
        title={copied ? "Copied" : "Copy command"}
        className="flex shrink-0 cursor-pointer items-center border-l border-border px-2.5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
      >
        {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
      </button>
    </div>
  );
}

function PhaseDot({ st }: { st: UpdateStatus }) {
  if (isUpdateBusy(st.phase)) {
    return <LoaderCircle className="h-3 w-3 animate-spin text-muted-foreground" />;
  }
  return (
    <span
      className={cn(
        "h-1.5 w-1.5 shrink-0 rounded-full",
        st.phase === "error"
          ? "bg-amber-500"
          : st.phase === "available" || st.phase === "ready"
            ? "bg-sky-500"
            : st.phase === "up_to_date"
              ? "bg-emerald-500"
              : "bg-muted-foreground/50"
      )}
    />
  );
}

/** Subtle header pill; hidden unless an update is available, in progress, or blocked. */
export function UpdateIndicator() {
  const { updateStatus: st, setUpdatesOpen } = useHespa();
  const kind = pillKind(st);
  if (!st || !kind) return null;
  const latest = displayVersion(st.latest_version);
  const label =
    kind === "busy" ? "Updating…" : kind === "error" ? "Update failed" : `Update ${latest}`;
  const title =
    kind === "busy"
      ? UPDATE_PHASE_LABELS[st.phase]
      : kind === "error"
        ? `Update to ${latest} failed${st.error ? `: ${st.error}` : ""}`
        : `Hespa ${latest} is available — open Updates`;

  return (
    <button
      type="button"
      onClick={() => setUpdatesOpen(true)}
      title={title}
      aria-label={title}
      className={cn(
        "inline-flex h-8 min-w-8 shrink-0 cursor-pointer items-center justify-center gap-1.5 rounded-full border px-2 text-[11px] font-medium transition-colors sm:h-7 sm:min-w-7 sm:px-2.5",
        kind === "update" &&
          "border-sky-500/35 bg-sky-500/10 text-sky-700 hover:bg-sky-500/15 dark:text-sky-300",
        kind === "busy" &&
          "border-border bg-secondary/60 text-muted-foreground hover:text-foreground",
        kind === "error" &&
          "border-amber-500/40 bg-amber-500/10 text-amber-700 hover:bg-amber-500/15 dark:text-amber-400"
      )}
    >
      {kind === "busy" ? (
        <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
      ) : kind === "error" ? (
        <TriangleAlert className="h-3.5 w-3.5" />
      ) : (
        <CircleArrowUp className="h-3.5 w-3.5" />
      )}
      <span className="hidden sm:inline">{label}</span>
    </button>
  );
}

function InfoRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-3 px-3 py-2 text-xs">
      <span className="shrink-0 text-muted-foreground">{label}</span>
      <span className="flex min-w-0 items-center gap-1.5 text-right text-foreground">{children}</span>
    </div>
  );
}

export function UpdatesDialog() {
  const {
    updateStatus: st,
    updatesOpen,
    setUpdatesOpen,
    checkForUpdate,
    applyUpdate,
    setAutoUpdate,
    daemonVersion,
    connected,
  } = useHespa();

  // First open without any prior check: check right away, like "Check for Updates…" elsewhere.
  useEffect(() => {
    if (updatesOpen && connected && st?.phase === "idle" && !st.last_checked_at) {
      checkForUpdate();
    }
  }, [updatesOpen, connected, st?.phase, st?.last_checked_at, checkForUpdate]);

  const newer = hasNewerRelease(st);
  const busy = isUpdateBusy(st?.phase);
  const disabled = st?.phase === "disabled";
  const canApply =
    Boolean(st?.can_self_update) &&
    newer &&
    (st?.phase === "available" || st?.phase === "ready" || st?.phase === "error");

  return (
    <Dialog open={updatesOpen} onOpenChange={setUpdatesOpen}>
      <DialogContent className="max-w-md gap-3.5" onOpenAutoFocus={(e) => e.preventDefault()}>
        <DialogHeader>
          <DialogTitle>Updates</DialogTitle>
          <DialogDescription>
            {st?.can_self_update
              ? "Hespa can download and install new releases on its own."
              : "Version information for this Hespa daemon."}
          </DialogDescription>
        </DialogHeader>

        {!st ? (
          <div className="flex items-center gap-2 rounded-lg border border-border px-3 py-3 text-xs text-muted-foreground">
            {connected ? (
              <>
                <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
                Waiting for update status from the daemon…
              </>
            ) : (
              <>Disconnected — running {displayVersion(daemonVersion)}</>
            )}
          </div>
        ) : (
          <>
            <div className="divide-y divide-border rounded-lg border border-border bg-secondary/30">
              <InfoRow label="Installed">
                <span className="font-mono tabular-nums">{displayVersion(st.current_version)}</span>
              </InfoRow>
              <InfoRow label="Latest">
                <span className="font-mono tabular-nums">
                  {st.latest_version ? displayVersion(st.latest_version) : "—"}
                </span>
                {newer && (
                  <span className="rounded border border-sky-500/30 bg-sky-500/10 px-1 text-[10px] font-medium text-sky-700 dark:text-sky-300">
                    new
                  </span>
                )}
              </InfoRow>
              <InfoRow label="Status">
                <PhaseDot st={st} />
                <span className="truncate">{UPDATE_PHASE_LABELS[st.phase]}</span>
              </InfoRow>
              <InfoRow label="Installed via">
                <span className="truncate">{INSTALL_METHOD_LABELS[st.install_method]}</span>
              </InfoRow>
              <InfoRow label="Last checked">
                <span className="truncate" title={st.last_checked_at ? formatDateTime(st.last_checked_at) : undefined}>
                  {relativeTime(st.last_checked_at)}
                </span>
              </InfoRow>
            </div>

            {st.phase === "error" && st.error && (
              <div className="flex gap-2 rounded-lg border border-amber-500/35 bg-amber-500/8 px-3 py-2.5 text-xs text-amber-800 dark:text-amber-300">
                <TriangleAlert className="mt-px h-3.5 w-3.5 shrink-0" />
                <span className="min-w-0 break-words">{st.error}</span>
              </div>
            )}

            {st.phase === "waiting_for_idle" && (
              <p className="text-xs text-muted-foreground">
                The update is installed as soon as no agent turn is running. The daemon then
                restarts on its own.
              </p>
            )}

            {!st.can_self_update && !disabled && (
              <div className="flex flex-col gap-2 rounded-lg border border-border px-3 py-2.5">
                <p className="text-xs text-muted-foreground">
                  {/* For managed installs the daemon explains in `error` why it cannot self-update. */}
                  {(st.phase !== "error" && st.error) || INSTALL_METHOD_HINTS[st.install_method]}
                </p>
                {st.manual_command && <CopyCommand command={st.manual_command} />}
              </div>
            )}

            {disabled && (
              <p className="text-xs text-muted-foreground">
                {/* While disabled, `error` carries the opt-out reason, not a failure. */}
                <span className="font-medium text-foreground/80">Reason: </span>
                {st.error ||
                  (st.install_method === "dev"
                    ? INSTALL_METHOD_HINTS.dev
                    : "Update checks are turned off by configuration or environment.")}
              </p>
            )}

            <label
              className={cn(
                "flex items-start justify-between gap-4 rounded-lg border border-border px-3 py-2.5",
                (!st.can_self_update || disabled) && "opacity-60"
              )}
            >
              <span className="flex flex-col gap-0.5">
                <span className="text-[13px] font-medium text-foreground">Automatic updates</span>
                <span className="text-[11.5px] leading-snug text-muted-foreground">
                  {st.can_self_update
                    ? "Download new releases in the background and install them while no agent is running."
                    : "Unavailable for this install method."}
                </span>
              </span>
              <Switch
                checked={st.auto_update}
                disabled={!st.can_self_update || disabled}
                onCheckedChange={(v) => setAutoUpdate(v)}
                aria-label="Automatic updates"
                className="mt-0.5"
              />
            </label>

            {newer && (st.release_notes || st.release_url) && (
              <div className="flex flex-col gap-2">
                <h3 className="text-xs font-medium text-foreground">
                  What's new in {displayVersion(st.latest_version)}
                </h3>
                <ReleaseNotes markdown={st.release_notes} url={st.release_url} />
              </div>
            )}
          </>
        )}

        <DialogFooter className="flex-wrap">
          <Button
            variant="ghost"
            size="sm"
            onClick={checkForUpdate}
            disabled={!st || !connected || busy || disabled}
          >
            {st?.phase === "checking" ? (
              <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <RefreshCw className="h-3.5 w-3.5" />
            )}
            Check again
          </Button>
          {st?.can_self_update && newer && (
            <Button
              variant="default"
              size="sm"
              onClick={applyUpdate}
              disabled={!connected || !canApply}
            >
              {busy ? (
                <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <CircleArrowUp className="h-3.5 w-3.5" />
              )}
              {busy ? "Updating…" : st.phase === "error" ? "Retry update" : "Update now"}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** One-time "What's new" after the daemon replaced itself; closing acknowledges the notes. */
export function WhatsNewDialog() {
  const { updateStatus: st, ackUpdateNotes, daemonUpdatedTo, reloadForUpdate } = useHespa();
  const ju = st?.just_updated ?? null;
  const open = Boolean(ju);

  const close = () => ackUpdateNotes();

  return (
    <Dialog open={open} onOpenChange={(v) => !v && close()}>
      <DialogContent className="max-w-md gap-3.5" onOpenAutoFocus={(e) => e.preventDefault()}>
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Sparkles className="h-4 w-4 text-muted-foreground" />
            Hespa updated
          </DialogTitle>
          <DialogDescription className="font-mono tabular-nums">
            {ju ? `${displayVersion(ju.from_version)} → ${displayVersion(ju.to_version)}` : ""}
          </DialogDescription>
        </DialogHeader>
        {ju && (ju.release_notes || ju.release_url) ? (
          <ReleaseNotes markdown={ju.release_notes} url={ju.release_url} />
        ) : (
          <p className="text-xs text-muted-foreground">
            The daemon is now running the new version.
          </p>
        )}
        <DialogFooter>
          {daemonUpdatedTo ? (
            <>
              <Button variant="ghost" size="sm" onClick={close}>
                Later
              </Button>
              <Button
                variant="default"
                size="sm"
                onClick={() => {
                  ackUpdateNotes();
                  reloadForUpdate();
                }}
              >
                <RotateCw className="h-3.5 w-3.5" />
                Reload page
              </Button>
            </>
          ) : (
            <Button variant="default" size="sm" onClick={close}>
              Got it
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Persistent notice: this page was served by an older daemon than the one now connected. */
export function UpdateReloadNotice() {
  const { daemonUpdatedTo, daemonDowngraded, reloadForUpdate } = useHespa();
  const [dismissedFor, setDismissedFor] = useState<string | null>(null);
  if (!daemonUpdatedTo || dismissedFor === daemonUpdatedTo) return null;
  return (
    <div
      role="status"
      aria-live="polite"
      className="flex items-center gap-2.5 rounded-lg border border-sky-500/35 bg-popover px-3 py-2 text-xs text-popover-foreground shadow-lg"
    >
      <CircleArrowUp className="h-3.5 w-3.5 shrink-0 text-sky-600 dark:text-sky-400" />
      <span className="flex-1">
        {daemonDowngraded ? "Hespa now runs" : "Hespa was updated to"}{" "}
        <span className="font-mono tabular-nums">{displayVersion(daemonUpdatedTo)}</span>
      </span>
      <Button variant="default" size="xs" onClick={reloadForUpdate}>
        <RotateCw className="h-3 w-3" />
        Reload
      </Button>
      <button
        type="button"
        onClick={() => setDismissedFor(daemonUpdatedTo)}
        aria-label="Dismiss"
        className="cursor-pointer rounded p-0.5 text-muted-foreground hover:text-foreground"
      >
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}

/** Compact version line for the sidebar footer; opens the Updates dialog. */
export function UpdateFooter() {
  const { updateStatus: st, daemonVersion, setUpdatesOpen } = useHespa();
  const version = displayVersion(st?.current_version ?? daemonVersion);
  const kind = pillKind(st);
  let status: ReactNode = null;
  if (kind === "update") {
    status = (
      <span className="flex items-center gap-1 text-sky-700 dark:text-sky-300">
        <span className="h-1.5 w-1.5 rounded-full bg-sky-500" />
        {displayVersion(st?.latest_version)} available
      </span>
    );
  } else if (kind === "busy") {
    status = (
      <span className="flex items-center gap-1">
        <LoaderCircle className="h-3 w-3 animate-spin" />
        Updating…
      </span>
    );
  } else if (kind === "error") {
    status = <span className="text-amber-700 dark:text-amber-400">Update failed</span>;
  } else if (st?.phase === "up_to_date") {
    status = <span>Up to date</span>;
  }

  return (
    <button
      type="button"
      onClick={() => setUpdatesOpen(true)}
      title="Updates"
      className="flex min-h-8 w-full cursor-pointer items-center justify-between gap-2 border-t border-sidebar-border px-3.5 py-1.5 text-[11px] text-muted-foreground transition-colors hover:bg-sidebar-accent/60 hover:text-foreground"
    >
      <span className="font-mono tabular-nums">Hespa {version}</span>
      {status}
    </button>
  );
}
