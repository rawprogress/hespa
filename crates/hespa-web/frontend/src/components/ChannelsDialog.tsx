import { useEffect, useState } from "react";
import { KeyRound, RefreshCw } from "lucide-react";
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
import {
  channelLabel,
  channelStateLabel,
  channelStateVariant,
  channelSummary,
  relativeTime,
} from "@/lib/channels";
import { formatDateTime } from "@/lib/format";
import { useHespa } from "@/lib/store";
import type { ChannelStatus } from "@/lib/types";
import { cn } from "@/lib/utils";

function StateBadge({ status }: { status: ChannelStatus }) {
  return (
    <Badge variant={channelStateVariant(status.state)} className="font-sans">
      <span
        aria-hidden
        className={cn(
          "h-1.5 w-1.5 rounded-full bg-current",
          status.state === "starting" && "animate-pulse",
          status.state === "not_configured" && "opacity-40"
        )}
      />
      {channelStateLabel(status.state)}
    </Badge>
  );
}

function Num({ value, attention = false }: { value: number; attention?: boolean }) {
  return (
    <span
      className={cn(
        "font-mono tabular-nums",
        value === 0 ? "text-muted-foreground" : attention ? "text-amber-700 dark:text-amber-400" : "text-foreground"
      )}
    >
      {value}
    </span>
  );
}

function detailText(s: ChannelStatus): string {
  if (s.detail) return s.detail;
  if (s.state === "not_configured") return `Add a [${s.channel}] section to config.toml`;
  return "";
}

/** `/channels`: live status of every channel bridge (Telegram, Discord, Slack, Matrix, Signal, Email). */
export function ChannelsDialog() {
  const {
    channelsOpen,
    setChannelsOpen,
    channelStatuses,
    connected,
    sendFrame,
    pairingCodes,
    setInboxTab,
    setInboxOpen,
  } = useHespa();
  const [, setTick] = useState(0);

  useEffect(() => {
    if (!channelsOpen || !connected) return;
    sendFrame({ type: "list_channels" }, { silent: true });
  }, [channelsOpen, connected, sendFrame]);

  // Keep "last inbound" relative times fresh while the dialog is open.
  useEffect(() => {
    if (!channelsOpen) return;
    const t = window.setInterval(() => setTick((n) => n + 1), 30_000);
    return () => window.clearInterval(t);
  }, [channelsOpen]);

  const summary = channelSummary(channelStatuses);
  const openPairing = () => {
    setChannelsOpen(false);
    setInboxTab("pairing");
    setInboxOpen(true);
    sendFrame({ type: "list_pairing_codes" }, { silent: true });
  };

  return (
    <Dialog open={channelsOpen} onOpenChange={setChannelsOpen}>
      <DialogContent className="max-w-4xl grid-cols-[minmax(0,1fr)]">
        <DialogHeader>
          <DialogTitle>Channels</DialogTitle>
          <DialogDescription>
            {summary.configured === 0
              ? "No channel bridge is configured. Add a [telegram], [discord], [slack], [matrix], [signal] or [email] section to config.toml."
              : `${summary.connected} of ${summary.configured} configured ${
                  summary.configured === 1 ? "bridge" : "bridges"
                } connected${summary.attention > 0 ? ` · ${summary.attention} need attention` : ""}.`}
          </DialogDescription>
        </DialogHeader>

        {/* Desktop: table */}
        <div className="hidden overflow-x-auto rounded-lg border border-border sm:block">
          <table className="w-full text-xs">
            <thead>
              <tr className="border-b border-border text-left text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                <th className="px-3 py-2 font-medium">Channel</th>
                <th className="px-3 py-2 font-medium">State</th>
                <th className="px-3 py-2 font-medium">Account</th>
                <th className="px-3 py-2 text-right font-medium">Chats</th>
                <th className="px-3 py-2 text-right font-medium">Routes</th>
                <th className="px-3 py-2 text-right font-medium" title="Replies waiting in the outbound retry queue">
                  Queued
                </th>
                <th className="px-3 py-2 font-medium">Last inbound</th>
                <th className="px-3 py-2 font-medium">Detail</th>
              </tr>
            </thead>
            <tbody>
              {channelStatuses.map((s) => {
                const off = s.state === "not_configured";
                return (
                  <tr
                    key={s.channel}
                    className={cn("border-b border-border align-top last:border-b-0", off && "text-muted-foreground")}
                  >
                    <td className="px-3 py-2 font-medium text-foreground">{channelLabel(s.channel)}</td>
                    <td className="px-3 py-2">
                      <StateBadge status={s} />
                    </td>
                    <td className="max-w-[180px] truncate px-3 py-2 font-mono text-[11px]" title={s.account ?? undefined}>
                      {s.account || "—"}
                    </td>
                    <td className="px-3 py-2 text-right">
                      <Num value={s.allowed_chats} />
                    </td>
                    <td className="px-3 py-2 text-right">
                      <Num value={s.routes} />
                    </td>
                    <td className="px-3 py-2 text-right">
                      <Num value={s.outbound_pending} attention />
                    </td>
                    <td
                      className="whitespace-nowrap px-3 py-2 text-muted-foreground"
                      title={s.last_inbound_at ? formatDateTime(s.last_inbound_at) : undefined}
                    >
                      {relativeTime(s.last_inbound_at)}
                    </td>
                    <td
                      className={cn(
                        "min-w-[200px] max-w-[340px] px-3 py-2 [overflow-wrap:anywhere]",
                        s.state === "failed" ? "text-destructive" : "text-muted-foreground"
                      )}
                    >
                      {detailText(s) || "—"}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>

        {/* Mobile: stacked rows */}
        <ul className="divide-y divide-border rounded-lg border border-border sm:hidden">
          {channelStatuses.map((s) => (
            <li key={s.channel} className="space-y-1.5 px-3 py-2.5 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="font-medium text-foreground">{channelLabel(s.channel)}</span>
                <StateBadge status={s} />
              </div>
              {s.account && (
                <div className="truncate font-mono text-[11px] text-muted-foreground">{s.account}</div>
              )}
              {s.state !== "not_configured" && (
                <div className="flex flex-wrap gap-x-3 gap-y-1 text-muted-foreground">
                  <span>
                    chats <Num value={s.allowed_chats} />
                  </span>
                  <span>
                    routes <Num value={s.routes} />
                  </span>
                  <span>
                    queued <Num value={s.outbound_pending} attention />
                  </span>
                  <span>last inbound {relativeTime(s.last_inbound_at)}</span>
                </div>
              )}
              {detailText(s) && (
                <p className={cn("break-words", s.state === "failed" ? "text-destructive" : "text-muted-foreground")}>
                  {detailText(s)}
                </p>
              )}
            </li>
          ))}
        </ul>

        <DialogFooter className="flex-wrap">
          <Button
            variant="ghost"
            onClick={() => sendFrame({ type: "list_channels" })}
            disabled={!connected}
            title="Refresh channel status"
          >
            <RefreshCw className="h-3.5 w-3.5" />
            Refresh
          </Button>
          <Button variant="outline" onClick={openPairing} title="Review channel DM pairing requests">
            <KeyRound className="h-3.5 w-3.5" />
            Pairing requests
            {pairingCodes.length > 0 && (
              <span className="rounded-full bg-primary/15 px-1.5 font-mono text-[10px] font-semibold tabular-nums">
                {pairingCodes.length}
              </span>
            )}
          </Button>
          <Button variant="secondary" onClick={() => setChannelsOpen(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
