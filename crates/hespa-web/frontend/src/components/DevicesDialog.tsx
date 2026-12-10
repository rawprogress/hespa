import { useEffect, useMemo, useState } from "react";
import { HespaMark } from "@/components/HespaMark";
import {
  Bell,
  BellOff,
  Check,
  Copy,
  LoaderCircle,
  LogOut,
  MonitorSmartphone,
  QrCode,
  RefreshCw,
  Send,
  TriangleAlert,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/controls";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { copyToClipboard, formatDateTime } from "@/lib/format";
import {
  PUSH_UNSUPPORTED_HINTS,
  REACHABLE_SOURCE_LABELS,
  disablePushHere,
  enablePushHere,
  fetchAuthStatus,
  formatPairingCode,
  isPushEnabledHere,
  logoutThisBrowser,
  pushSupport,
  TEST_PRIORITIES,
  escalationSummary,
  type PriorityChoice,
  priorityLabel,
  quietBypassSummary,
  quietHoursSummary,
} from "@/lib/remote";
import { useHespa } from "@/lib/store";
import type { PairingInfo, WebSessionInfo } from "@/lib/types";
import { cn } from "@/lib/utils";

const QUIET_ZONE = 4;

/** QR code drawn from the daemon's module rows (dark on white, with a quiet zone). */
export function QrSvg({ rows, label, className }: { rows: string[]; label: string; className?: string }) {
  const path = useMemo(() => {
    let d = "";
    rows.forEach((row, y) => {
      let x = 0;
      while (x < row.length) {
        if (row[x] === "1") {
          let w = 1;
          while (x + w < row.length && row[x + w] === "1") w++;
          d += `M${x + QUIET_ZONE} ${y + QUIET_ZONE}h${w}v1h-${w}z`;
          x += w;
        } else {
          x++;
        }
      }
    });
    return d;
  }, [rows]);
  const size = (rows[0]?.length ?? 0) + QUIET_ZONE * 2;
  if (rows.length === 0) return null;
  return (
    <svg
      viewBox={`0 0 ${size} ${size}`}
      role="img"
      aria-label={label}
      shapeRendering="crispEdges"
      className={cn("rounded-lg", className)}
    >
      <rect width={size} height={size} fill="#ffffff" />
      <path d={path} fill="#000000" />
    </svg>
  );
}

function useCountdown(expiresAt: string | null): number | null {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!expiresAt) return;
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [expiresAt]);
  if (!expiresAt) return null;
  const end = Date.parse(expiresAt);
  if (Number.isNaN(end)) return null;
  return Math.max(0, Math.round((end - now) / 1000));
}

function relative(iso: string): string {
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return "";
  const secs = Math.round((Date.now() - t) / 1000);
  if (secs < 60) return "just now";
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins} min ago`;
  const hours = Math.round(mins / 60);
  if (hours < 24) return `${hours} h ago`;
  return formatDateTime(iso);
}

function SectionTitle({ children }: { children: React.ReactNode }) {
  return (
    <h3 className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
      {children}
    </h3>
  );
}

function PairingPanel({
  pairing,
  onNewCode,
  onDone,
}: {
  pairing: PairingInfo;
  onNewCode: () => void;
  onDone: () => void;
}) {
  const remaining = useCountdown(pairing.expires_at);
  const expired = remaining === 0;
  const [copied, setCopied] = useState(false);
  const source = pairing.source ?? "loopback";

  return (
    <div className="flex flex-col items-center gap-3 rounded-lg border border-border bg-background/60 p-4">
      <div className={cn("w-full max-w-[240px] transition-opacity", expired && "opacity-25")}>
        <QrSvg rows={pairing.qr ?? []} label={`Pairing QR code for ${pairing.base_url}`} className="w-full" />
      </div>
      <div className="text-center">
        <div className="font-mono text-xl font-semibold tracking-[0.18em]">
          {formatPairingCode(pairing.code)}
        </div>
        <div className="mt-1 text-xs text-muted-foreground tabular-nums">
          {expired
            ? "Expired — create a new code"
            : remaining !== null
              ? `Expires in ${Math.floor(remaining / 60)}:${String(remaining % 60).padStart(2, "0")} · works once`
              : "Works once"}
          <span className="sm:hidden"> · {REACHABLE_SOURCE_LABELS[source]}</span>
        </div>
      </div>
      <div className="flex w-full items-center gap-2 rounded-md border border-border bg-card px-2.5 py-1.5">
        <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground" title={pairing.url}>
          {pairing.base_url}
        </span>
        <Badge variant="outline" className="hidden shrink-0 sm:inline-flex">
          {REACHABLE_SOURCE_LABELS[source]}
        </Badge>
        <button
          type="button"
          aria-label="Copy pairing link"
          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer"
          onClick={() =>
            void copyToClipboard(pairing.url).then((ok) => {
              if (!ok) return;
              setCopied(true);
              window.setTimeout(() => setCopied(false), 1200);
            })
          }
        >
          {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
        </button>
      </div>
      {(pairing.warnings ?? []).map((w) => (
        <div key={w} className="flex w-full gap-2 text-xs text-amber-600 dark:text-amber-400">
          <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span className="min-w-0 break-words">{w}</span>
        </div>
      ))}
      <p className="text-center text-xs text-muted-foreground">
        Scan with the phone's camera. The device stays signed in until you sign it out here.
      </p>
      <div className="flex gap-2">
        <Button size="sm" variant="secondary" onClick={onNewCode}>
          <RefreshCw className="h-3.5 w-3.5" />
          New code
        </Button>
        <Button size="sm" variant="ghost" onClick={onDone}>
          Done
        </Button>
      </div>
    </div>
  );
}

function DeviceRow({
  device,
  current,
  onRevoke,
}: {
  device: WebSessionInfo;
  current: boolean;
  onRevoke: () => void;
}) {
  return (
    <li className="flex items-center gap-3 px-3 py-2.5">
      <MonitorSmartphone className="h-4 w-4 shrink-0 text-muted-foreground" />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2 text-[13px]">
          <span className="truncate font-medium">{device.label}</span>
          {current && <Badge variant="secondary">This device</Badge>}
        </div>
        <div className="truncate text-[11px] text-muted-foreground">
          {device.origin === "pairing" ? "Paired" : "Signed in with token"} · active{" "}
          {relative(device.last_seen_at)}
          {device.push_subscriptions ? " · notifications on" : ""}
        </div>
      </div>
      <Button size="xs" variant="ghost" onClick={onRevoke} aria-label={`Sign out ${device.label}`}>
        Sign out
      </Button>
    </li>
  );
}

function StatusRow({ label, value, ok }: { label: string; value: string; ok?: boolean }) {
  return (
    <div className="flex items-start justify-between gap-4 py-1.5 text-[13px]">
      <span className="shrink-0 text-muted-foreground">{label}</span>
      <span
        className={cn(
          "flex min-w-0 items-center justify-end gap-1.5 text-right",
          ok === false && "text-muted-foreground"
        )}
      >
        {ok !== undefined && (
          <span
            className={cn("h-1.5 w-1.5 rounded-full", ok ? "bg-emerald-500" : "bg-muted-foreground/50")}
          />
        )}
        {value}
      </span>
    </div>
  );
}

/** Devices & notifications: pair another device, signed-in devices, phone notifications. */
export function DevicesDialog() {
  const { remote, confirmAction, showToast } = useHespa();
  const {
    devicesOpen,
    setDevicesOpen,
    webSessions,
    remoteNotify,
    pairing,
    createPairing,
    clearPairing,
    listWebSessions,
    revokeWebSession,
    sendTestNotification,
    testSending,
  } = remote;

  const [currentId, setCurrentId] = useState<string | null>(null);
  const [signedInBySession, setSignedInBySession] = useState(false);
  const [pushOn, setPushOn] = useState(false);
  const [pushBusy, setPushBusy] = useState(false);
  const support = useMemo(() => pushSupport(), []);

  useEffect(() => {
    if (!devicesOpen) return;
    void fetchAuthStatus().then((st) => {
      setCurrentId(st?.session?.id ?? null);
      setSignedInBySession(st?.method === "session");
    });
    void isPushEnabledHere().then(setPushOn);
  }, [devicesOpen]);

  // Watch for the new device while a pairing code is on screen.
  useEffect(() => {
    if (!devicesOpen || !pairing) return;
    const t = window.setInterval(listWebSessions, 3000);
    return () => window.clearInterval(t);
  }, [devicesOpen, pairing, listWebSessions]);

  const togglePush = async (next: boolean) => {
    setPushBusy(true);
    try {
      if (next) {
        await enablePushHere();
        showToast("Notifications enabled on this device", true);
      } else {
        await disablePushHere();
        showToast("Notifications turned off on this device", true);
      }
      setPushOn(await isPushEnabledHere());
      listWebSessions();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "Could not change notifications", false);
      setPushOn(await isPushEnabledHere());
    } finally {
      setPushBusy(false);
    }
  };

  const sessions = webSessions ?? [];
  const notify = remoteNotify;
  const [testPriority, setTestPriority] = useState<PriorityChoice>("normal");

  return (
    <Dialog open={devicesOpen} onOpenChange={setDevicesOpen}>
      <DialogContent className="max-w-md grid-cols-[minmax(0,1fr)]">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <HespaMark className="h-5 w-5" />
            Devices &amp; notifications
          </DialogTitle>
          <DialogDescription>
            Use Hespa from your phone: pair it once, then get notified when an agent needs you.
          </DialogDescription>
        </DialogHeader>

        <section className="space-y-2.5">
          <SectionTitle>Pair a device</SectionTitle>
          {pairing ? (
            <PairingPanel pairing={pairing} onNewCode={createPairing} onDone={clearPairing} />
          ) : (
            <Button variant="secondary" className="w-full" onClick={createPairing}>
              <QrCode className="h-4 w-4" />
              Pair a phone or another browser
            </Button>
          )}
        </section>

        <section className="space-y-2.5">
          <div className="flex items-center justify-between">
            <SectionTitle>Signed-in devices</SectionTitle>
            {sessions.length > 1 && (
              <Button
                size="xs"
                variant="ghost"
                onClick={() =>
                  confirmAction({
                    title: "Sign out every device",
                    description:
                      "Every paired phone and browser is signed out and stops receiving notifications. They need a new pairing code or token link to sign in again.",
                    confirmLabel: "Sign out all",
                    destructive: true,
                    onConfirm: () => revokeWebSession("all"),
                  })
                }
              >
                Sign out all
              </Button>
            )}
          </div>
          {webSessions === null ? (
            <div className="flex justify-center py-3 text-muted-foreground">
              <LoaderCircle className="h-4 w-4 animate-spin" />
            </div>
          ) : sessions.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border px-3 py-3 text-center text-xs text-muted-foreground">
              No signed-in devices. Browsers on this computer don't need to sign in.
            </p>
          ) : (
            <ul className="divide-y divide-border rounded-lg border border-border">
              {sessions.map((d) => (
                <DeviceRow
                  key={d.id}
                  device={d}
                  current={d.id === currentId}
                  onRevoke={() =>
                    confirmAction({
                      title: `Sign out ${d.label}`,
                      description:
                        d.id === currentId
                          ? "This browser is signed out right away and needs a new pairing code to sign in again."
                          : "The device is signed out right away and stops receiving notifications.",
                      confirmLabel: "Sign out",
                      destructive: true,
                      onConfirm: () => revokeWebSession(d.id),
                    })
                  }
                />
              ))}
            </ul>
          )}
        </section>

        <section className="space-y-2">
          <SectionTitle>Notifications</SectionTitle>
          <div className="rounded-lg border border-border px-3 py-1.5">
            <StatusRow
              label="Web Push"
              value={
                notify?.web_push
                  ? `${notify.push_subscriptions ?? 0} ${notify.push_subscriptions === 1 ? "device" : "devices"}`
                  : "off"
              }
              ok={!!notify?.web_push}
            />
            <StatusRow label="ntfy" value={notify?.ntfy ? "configured" : "not configured"} ok={!!notify?.ntfy} />
            <StatusRow label="Quiet hours" value={quietHoursSummary(notify)} />
            {notify?.quiet_hours && <StatusRow label="Gets through" value={quietBypassSummary(notify)} />}
            <StatusRow label="Escalation" value={escalationSummary(notify)} />
            {notify?.priorities && Object.keys(notify.priorities).length > 0 && (
              <StatusRow
                label="Priorities"
                value={Object.entries(notify.priorities)
                  .map(([kind, p]) => `${kind} ${priorityLabel(p)}`)
                  .join(" · ")}
              />
            )}
          </div>

          <div className="flex items-center justify-between gap-3 rounded-lg border border-border px-3 py-2.5">
            <div className="min-w-0">
              <div className="flex items-center gap-2 text-[13px] font-medium">
                {pushOn ? <Bell className="h-4 w-4" /> : <BellOff className="h-4 w-4 text-muted-foreground" />}
                Notifications on this device
              </div>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                {support.supported
                  ? "Permission prompts, questions, plan reviews, long turns and failures."
                  : PUSH_UNSUPPORTED_HINTS[support.reason]}
              </p>
            </div>
            {pushBusy ? (
              <LoaderCircle className="h-4 w-4 shrink-0 animate-spin text-muted-foreground" />
            ) : (
              <Switch
                checked={pushOn}
                disabled={!support.supported || (!pushOn && notify?.web_push === false)}
                onCheckedChange={(v) => void togglePush(v)}
                aria-label="Notifications on this device"
              />
            )}
          </div>
          <p className="text-[11px] leading-relaxed text-muted-foreground">
            Web Push is delivered through your browser vendor's push service (end-to-end
            encrypted); Hespa uses no other relay. Quiet hours and priorities are set under{" "}
            <code className="font-mono">[notifications]</code> in config.toml.
          </p>

          <div className="flex flex-wrap gap-2 pt-1">
            <select
              aria-label="Test notification priority"
              value={testPriority}
              onChange={(e) => setTestPriority(e.target.value as PriorityChoice)}
              className="h-8 rounded-md border border-border bg-background px-2 text-[12px]"
            >
              {TEST_PRIORITIES.map((p) => (
                <option key={p.value} value={p.value}>
                  {p.label}
                </option>
              ))}
            </select>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => sendTestNotification(testPriority)}
              disabled={testSending}
            >
              {testSending ? (
                <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Send className="h-3.5 w-3.5" />
              )}
              Send test notification
            </Button>
            {signedInBySession && (
              <Button
                size="sm"
                variant="ghost"
                onClick={() =>
                  confirmAction({
                    title: "Sign out this browser",
                    description: "You need a new pairing code or token link to sign in again.",
                    confirmLabel: "Sign out",
                    destructive: true,
                    onConfirm: () => {
                      void (async () => {
                        await disablePushHere().catch(() => undefined);
                        await logoutThisBrowser().catch(() => undefined);
                        window.location.replace("/");
                      })();
                    },
                  })
                }
              >
                <LogOut className="h-3.5 w-3.5" />
                Sign out this browser
              </Button>
            )}
          </div>
        </section>
      </DialogContent>
    </Dialog>
  );
}
