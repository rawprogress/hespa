import { useCallback, useMemo, useRef, useState } from "react";
import type {
  AuthStatus,
  ClientFrame,
  NotifyPriority,
  ServerFrame,
  PairingInfo,
  ReachableUrlSource,
  RemoteNotifyStatus,
  WebSessionInfo,
} from "./types";

type SendFrame = (frame: ClientFrame, opts?: { silent?: boolean }) => boolean;
type ShowToast = (text: string, ok?: boolean) => void;

// ---------------------------------------------------------------------------
// HTTP helpers (cookie-authenticated; the daemon token never lives in the page)
// ---------------------------------------------------------------------------

/** Error raised by the daemon's JSON auth endpoints (`{ error, message }`). */
export class AuthRequestError extends Error {
  constructor(
    public readonly code: string,
    message: string,
    public readonly status: number
  ) {
    super(message);
  }
}

async function readError(resp: Response, fallback: string): Promise<AuthRequestError> {
  let code = "error";
  let message = fallback;
  try {
    const body = (await resp.json()) as { error?: string; message?: string };
    if (body.error) code = body.error;
    if (body.message) message = body.message;
  } catch {
    // non-JSON body
  }
  return new AuthRequestError(code, message, resp.status);
}

export async function fetchAuthStatus(): Promise<AuthStatus | null> {
  try {
    const resp = await fetch("/auth/status", { credentials: "same-origin", cache: "no-store" });
    if (!resp.ok) return null;
    return (await resp.json()) as AuthStatus;
  } catch {
    return null;
  }
}

/** Normalizes a typed or scanned pairing code (`abcd-efgh` → `ABCDEFGH`). */
export function normalizePairingCode(raw: string): string {
  return raw.toUpperCase().replace(/[^A-Z0-9]/g, "");
}

/** Groups a pairing code for display (`ABCDEFGH` → `ABCD-EFGH`). */
export function formatPairingCode(code: string): string {
  const c = normalizePairingCode(code);
  return c.length === 8 ? `${c.slice(0, 4)}-${c.slice(4)}` : c;
}

/** Exchanges a one-time pairing code for a session cookie. */
export async function pairWithCode(code: string): Promise<void> {
  const resp = await fetch("/auth/pair", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ code: normalizePairingCode(code) }),
  });
  if (!resp.ok) throw await readError(resp, "Pairing failed.");
}

export async function logoutThisBrowser(): Promise<void> {
  await fetch("/auth/logout", { method: "POST", credentials: "same-origin" });
}

export const REACHABLE_SOURCE_LABELS: Record<ReachableUrlSource, string> = {
  configured: "Configured public URL",
  tailscale: "Tailscale",
  lan: "Local network",
  bind: "Bind address",
  loopback: "This computer only",
};

// ---------------------------------------------------------------------------
// Web Push (this browser)
// ---------------------------------------------------------------------------

export type PushSupport =
  | { supported: true }
  | { supported: false; reason: "insecure" | "ios_install" | "unsupported" };

function isIos(): boolean {
  const ua = navigator.userAgent;
  return /iPad|iPhone|iPod/.test(ua) || (ua.includes("Macintosh") && navigator.maxTouchPoints > 1);
}

function isStandalone(): boolean {
  return (
    window.matchMedia?.("(display-mode: standalone)").matches ||
    (navigator as Navigator & { standalone?: boolean }).standalone === true
  );
}

export function pushSupport(): PushSupport {
  if (!window.isSecureContext) return { supported: false, reason: "insecure" };
  const hasApis =
    "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
  if (isIos() && !isStandalone()) return { supported: false, reason: "ios_install" };
  if (!hasApis) return { supported: false, reason: "unsupported" };
  return { supported: true };
}

export const PUSH_UNSUPPORTED_HINTS: Record<"insecure" | "ios_install" | "unsupported", string> = {
  insecure:
    "Notifications need HTTPS (or localhost). Serve Hespa over HTTPS, e.g. with `tailscale serve`, and open that URL.",
  ios_install:
    "On iPhone and iPad, add Hespa to the Home Screen (Share → Add to Home Screen) and open it from there to enable notifications.",
  unsupported: "This browser does not support Web Push notifications.",
};

export function urlBase64ToUint8Array(base64: string): Uint8Array<ArrayBuffer> {
  const padding = "=".repeat((4 - (base64.length % 4)) % 4);
  const raw = atob((base64 + padding).replace(/-/g, "+").replace(/_/g, "/"));
  const out = new Uint8Array(new ArrayBuffer(raw.length));
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

async function currentSubscription(): Promise<PushSubscription | null> {
  if (pushSupport().supported !== true) return null;
  const reg = await navigator.serviceWorker.getRegistration();
  return (await reg?.pushManager.getSubscription()) ?? null;
}

export async function isPushEnabledHere(): Promise<boolean> {
  try {
    return (await currentSubscription()) !== null && Notification.permission === "granted";
  } catch {
    return false;
  }
}

async function postSubscription(sub: PushSubscription): Promise<void> {
  const json = sub.toJSON();
  const resp = await fetch("/push/subscribe", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ endpoint: json.endpoint, keys: json.keys }),
  });
  if (!resp.ok) throw await readError(resp, "The daemon rejected the push subscription.");
}

/** Asks for permission, subscribes this browser and registers it with the daemon. */
export async function enablePushHere(): Promise<void> {
  const support = pushSupport();
  if (support.supported !== true) throw new Error(PUSH_UNSUPPORTED_HINTS[support.reason]);
  const cfgResp = await fetch("/push/config", { credentials: "same-origin", cache: "no-store" });
  if (!cfgResp.ok) throw await readError(cfgResp, "Could not load the push configuration.");
  const cfg = (await cfgResp.json()) as { enabled: boolean; public_key: string | null };
  if (!cfg.enabled || !cfg.public_key) {
    throw new Error("Web Push is turned off on the daemon (`[notifications] web_push = false`).");
  }
  const permission = await Notification.requestPermission();
  if (permission !== "granted") {
    throw new Error("Notifications are blocked for this site. Allow them in the browser settings.");
  }
  const reg = await navigator.serviceWorker.ready;
  const key = urlBase64ToUint8Array(cfg.public_key);
  let sub = await reg.pushManager.getSubscription();
  // A subscription made for another VAPID key (daemon data dir reset) must be replaced.
  const existingKey = sub?.options.applicationServerKey;
  if (sub && existingKey) {
    const a = new Uint8Array(existingKey);
    if (a.length !== key.length || a.some((b, i) => b !== key[i])) {
      await sub.unsubscribe();
      sub = null;
    }
  }
  if (!sub) {
    sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
  }
  await postSubscription(sub);
}

export async function disablePushHere(): Promise<void> {
  const sub = await currentSubscription();
  if (!sub) return;
  const endpoint = sub.endpoint;
  await sub.unsubscribe().catch(() => false);
  await fetch("/push/unsubscribe", {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ endpoint }),
  }).catch(() => undefined);
}

// ---------------------------------------------------------------------------
// Store slice: devices & notifications dialog state
// ---------------------------------------------------------------------------

export interface RemoteAccessState {
  devicesOpen: boolean;
  setDevicesOpen: (open: boolean) => void;
  /** Opens the dialog and immediately creates a pairing code. */
  openPairing: () => void;
  webSessions: WebSessionInfo[] | null;
  remoteNotify: RemoteNotifyStatus | null;
  pairing: PairingInfo | null;
  createPairing: () => void;
  clearPairing: () => void;
  listWebSessions: () => void;
  revokeWebSession: (id: string) => void;
  sendTestNotification: (priority?: PriorityChoice) => void;
  testSending: boolean;
}

export interface RemoteAccessInternals extends RemoteAccessState {
  /** Feeds `pairing_created`, `web_sessions` and `test_notification_sent` frames. */
  handleRemoteFrame: (msg: ServerFrame) => void;
}

export function useRemoteAccess(sendFrame: SendFrame, showToast: ShowToast): RemoteAccessInternals {
  const [devicesOpen, setDevicesOpenState] = useState(false);
  const [webSessions, setWebSessions] = useState<WebSessionInfo[] | null>(null);
  const [remoteNotify, setRemoteNotify] = useState<RemoteNotifyStatus | null>(null);
  const [pairing, setPairing] = useState<PairingInfo | null>(null);
  const [testSending, setTestSending] = useState(false);
  const sendRef = useRef(sendFrame);
  sendRef.current = sendFrame;
  const toastRef = useRef(showToast);
  toastRef.current = showToast;
  /** Session ids known when the current pairing code was created (`"pending"` until the
   * device list has loaded). */
  const knownAtPairingRef = useRef<Set<string> | "pending" | null>(null);
  const sessionsRef = useRef<WebSessionInfo[] | null>(null);

  const listWebSessions = useCallback(() => {
    sendRef.current({ type: "list_web_sessions" }, { silent: true });
  }, []);

  const setDevicesOpen = useCallback(
    (open: boolean) => {
      setDevicesOpenState(open);
      if (open) listWebSessions();
      else {
        setPairing(null);
        knownAtPairingRef.current = null;
      }
    },
    [listWebSessions]
  );

  const createPairing = useCallback(() => {
    knownAtPairingRef.current = sessionsRef.current
      ? new Set(sessionsRef.current.map((s) => s.id))
      : "pending";
    sendRef.current({ type: "create_pairing" });
  }, []);

  const openPairing = useCallback(() => {
    setDevicesOpenState(true);
    listWebSessions();
    createPairing();
  }, [createPairing, listWebSessions]);

  const clearPairing = useCallback(() => {
    setPairing(null);
    knownAtPairingRef.current = null;
  }, []);

  const revokeWebSession = useCallback((id: string) => {
    sendRef.current({ type: "revoke_web_session", id });
  }, []);

  const sendTestNotification = useCallback((choice?: PriorityChoice) => {
    const priority = choice ? wirePriority(choice) : null;
    const frame: ClientFrame = { type: "send_test_notification", priority };
    if (sendRef.current(frame)) setTestSending(true);
  }, []);

  const handleRemoteFrame = useCallback((msg: ServerFrame) => {
    switch (msg.type) {
      case "pairing_created": {
        const p = msg.pairing;
        if (p) setPairing(p);
        break;
      }
      case "web_sessions": {
        const list = Array.isArray(msg.sessions) ? (msg.sessions) : [];
        sessionsRef.current = list;
        setWebSessions(list);
        if (msg.notify && typeof msg.notify === "object") {
          setRemoteNotify(msg.notify);
        }
        const known = knownAtPairingRef.current;
        if (known === "pending") {
          knownAtPairingRef.current = new Set(list.map((s) => s.id));
        } else if (known) {
          const fresh = list.find((s) => !known.has(s.id) && s.origin === "pairing");
          if (fresh) {
            knownAtPairingRef.current = null;
            setPairing(null);
            toastRef.current(`Paired: ${fresh.label}`, true);
          }
        }
        break;
      }
      case "test_notification_sent": {
        setTestSending(false);
        const channels = Array.isArray(msg.channels) ? (msg.channels) : [];
        toastRef.current(
          channels.includes("held")
            ? "Test notification held until quiet hours end (urgent gets through)"
            : channels.length > 0
              ? `Test notification sent via ${channels.map(channelLabel).join(", ")}`
              : "No notification channel is configured or reachable",
          channels.length > 0
        );
        break;
      }
      default:
        break;
    }
  }, []);

  return useMemo(
    () => ({
      devicesOpen,
      setDevicesOpen,
      openPairing,
      webSessions,
      remoteNotify,
      pairing,
      createPairing,
      clearPairing,
      listWebSessions,
      revokeWebSession,
      sendTestNotification,
      testSending,
      handleRemoteFrame,
    }),
    [
      devicesOpen,
      setDevicesOpen,
      openPairing,
      webSessions,
      remoteNotify,
      pairing,
      createPairing,
      clearPairing,
      listWebSessions,
      revokeWebSession,
      sendTestNotification,
      testSending,
      handleRemoteFrame,
    ]
  );
}

/** `web_push:2` → `Web Push (2 devices)`. */
/** A priority as offered in the UI: `normal` is the config alias of `default`. */
export type PriorityChoice = NotifyPriority | "normal";

/** Wire value of a UI priority choice (`normal` → `default`). */
export function wirePriority(choice: PriorityChoice): NotifyPriority {
  return choice === "normal" ? "default" : choice;
}

/** Priorities offered for the test notification. */
export const TEST_PRIORITIES: { value: PriorityChoice; label: string }[] = [
  { value: "low", label: "Low" },
  { value: "normal", label: "Normal" },
  { value: "high", label: "High" },
  { value: "urgent", label: "Urgent" },
];

/** Display name of a priority (`default` → normal). */
export function priorityLabel(p: NotifyPriority | undefined): string {
  return !p || p === "default" ? "normal" : p;
}

/** Quiet hours row: window, time zone, mode, held count. */
export function quietHoursSummary(n: Partial<RemoteNotifyStatus> | null | undefined): string {
  if (!n?.quiet_hours) return "off";
  const parts = [`${n.quiet_hours} (${n.timezone || "local time"})`];
  if (n.quiet_now) parts.push("active now");
  parts.push(n.quiet_hours_mode === "silent" ? "deliver silently" : "summary afterwards");
  if (n.held) parts.push(`${n.held} held`);
  return parts.join(" · ");
}

/** What gets through quiet hours. */
export function quietBypassSummary(n: Partial<RemoteNotifyStatus> | null | undefined): string {
  const through: string[] = [...(n?.quiet_hours_bypass ?? [])];
  if (n?.urgent_bypasses_quiet_hours) through.push("any urgent");
  return through.length ? through.join(", ") : "nothing";
}

/** Escalation row. */
export function escalationSummary(n: Partial<RemoteNotifyStatus> | null | undefined): string {
  const e = n?.escalation;
  if (!e || !e.enabled || e.max_retries <= 0) return "off";
  const base = `every ${Math.max(1, e.after_mins)} min, up to ${e.max_retries}×`;
  return n?.escalating ? `${base} · ${n.escalating} waiting` : base;
}

export function channelLabel(channel: string): string {
  if (channel === "desktop") return "desktop";
  if (channel === "ntfy") return "ntfy";
  const m = /^web_push:(\d+)$/.exec(channel);
  if (m) return `Web Push (${m[1]} ${m[1] === "1" ? "device" : "devices"})`;
  return channel;
}
