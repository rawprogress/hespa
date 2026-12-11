import { useCallback, useMemo, useRef, useState } from "react";
import type {
  BridgeClaim,
  ClientFrame,
  HubOverview,
  HubRequest,
  PeerScope,
  PeerTokenInfo,
  ServerFrame,
} from "./types";

type SendFrame = (frame: ClientFrame, opts?: { silent?: boolean }) => boolean;
type ShowToast = (text: string, ok?: boolean) => void;

/** Client capability for unsolicited `hub_request_updated` pushes. */
export const FEATURE_HUB = "hub";

/** An `@bot@host` address. */
export interface HubTarget {
  bot: string;
  host: string;
}

const HOST_RE = /^[A-Za-z0-9._-]{1,128}$/;

/** Splits `bot@host` (a leading `@` is fine); `null` for plain names or bad input. */
export function parseHubTarget(raw: string): HubTarget | null {
  let s = raw.trim();
  if (s.startsWith("@")) s = s.slice(1);
  const at = s.indexOf("@");
  if (at <= 0) return null;
  const bot = s.slice(0, at).trim();
  const host = s
    .slice(at + 1)
    .trim()
    .replace(/[:,]+$/, "");
  if (!bot || bot.length > 128 || /\s/.test(bot) || !HOST_RE.test(host)) return null;
  return { bot, host };
}

/**
 * Splits a composer message `@bot@host text` addressed to one of `knownHosts`
 * (case-insensitive). Anything else stays a normal message.
 */
export function hubAddress(
  text: string,
  knownHosts: string[]
): { target: HubTarget; body: string } | null {
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("@")) return null;
  const m = /\s/.exec(trimmed);
  const head = m ? trimmed.slice(0, m.index) : trimmed;
  const target = parseHubTarget(head);
  if (!target) return null;
  const known = knownHosts.some((h) => h.toLowerCase() === target.host.toLowerCase());
  if (!known) return null;
  const body = m ? trimmed.slice(m.index).trim() : "";
  return body ? { target, body } : null;
}

export const targetLabel = (r: Pick<HubRequest, "bot" | "host">) => `${r.bot}@${r.host}`;

/** Inserts or replaces `request` (newest first). */
export function upsertRequest(list: HubRequest[], request: HubRequest): HubRequest[] {
  return [request, ...list.filter((r) => r.correlation_id !== request.correlation_id)];
}

/** Running claims of one bot token on more than one host. */
export function bridgeConflicts(bridges: BridgeClaim[]): BridgeClaim[] {
  return bridges.filter(
    (c) =>
      c.state === "running" &&
      bridges.some((o) => o.state === "running" && o.fingerprint === c.fingerprint && o.host !== c.host)
  );
}

export function bridgeLabel(c: BridgeClaim): string {
  const fp = c.fingerprint.slice(0, 8);
  if (c.state === "running") return `${c.channel} ${fp} on ${c.host}: running`;
  return c.owner
    ? `${c.channel} ${fp} on ${c.host}: standby (${c.owner} runs it)`
    : `${c.channel} ${fp} on ${c.host}: standby`;
}

const emptyOverview = (): HubOverview => ({
  host_name: "",
  hosts: [],
  requests: [],
  inbox: [],
  bridges: [],
  tokens: [],
});

export interface HubState {
  hubOpen: boolean;
  setHubOpen: (open: boolean) => void;
  overview: HubOverview | null;
  loading: boolean;
  refresh: () => void;
  /** Sends `text` to `target` (`bot@host`); returns false when it could not be sent. */
  send: (target: string, text: string) => boolean;
  createToken: (name: string, scopes: PeerScope[]) => void;
  revokeToken: (id: string) => void;
  /** Gives up on an open request (it fails as cancelled and is no longer polled). */
  cancelRequest: (correlationId: string) => void;
  /** Secret of the token created last (shown once). */
  createdSecret: { token: PeerTokenInfo; secret: string } | null;
  clearSecret: () => void;
  /** Host names a composer `@bot@host` message may address. */
  knownHosts: string[];
}

export interface HubInternals extends HubState {
  handleHubFrame: (msg: ServerFrame) => void;
}

export function useHub(sendFrame: SendFrame, showToast: ShowToast, hostNames: string[]): HubInternals {
  const [hubOpen, setHubOpenState] = useState(false);
  const [overview, setOverview] = useState<HubOverview | null>(null);
  const [loading, setLoading] = useState(false);
  const [createdSecret, setCreatedSecret] = useState<{ token: PeerTokenInfo; secret: string } | null>(
    null
  );
  const sendRef = useRef(sendFrame);
  sendRef.current = sendFrame;
  const toastRef = useRef(showToast);
  toastRef.current = showToast;

  const refresh = useCallback(() => {
    if (sendRef.current({ type: "hub_overview", include_remote: true }, { silent: true })) {
      setLoading(true);
    }
  }, []);

  const setHubOpen = useCallback(
    (open: boolean) => {
      setHubOpenState(open);
      if (open) refresh();
      else setCreatedSecret(null);
    },
    [refresh]
  );

  const send = useCallback((target: string, text: string) => {
    const parsed = parseHubTarget(target);
    if (!parsed) {
      toastRef.current("Address the bot as bot@host (e.g. coder@mini)", false);
      return false;
    }
    if (!text.trim()) return false;
    return sendRef.current({
      type: "hub_send",
      target: `${parsed.bot}@${parsed.host}`,
      text: text.trim(),
    });
  }, []);

  const createToken = useCallback((name: string, scopes: PeerScope[]) => {
    sendRef.current({ type: "create_peer_token", name: name.trim(), scopes });
  }, []);

  const revokeToken = useCallback((id: string) => {
    sendRef.current({ type: "revoke_peer_token", id });
  }, []);

  const cancelRequest = useCallback((correlationId: string) => {
    sendRef.current({ type: "hub_cancel", correlation_id: correlationId });
  }, []);

  const clearSecret = useCallback(() => setCreatedSecret(null), []);

  const handleHubFrame = useCallback((msg: ServerFrame) => {
    switch (msg.type) {
      case "hub_overview": {
        setOverview(msg.overview);
        setLoading(false);
        break;
      }
      case "hub_request_updated": {
        const request = msg.request;
        setOverview((prev) => {
          const base = prev ?? emptyOverview();
          const before = base.requests.find((r) => r.correlation_id === request.correlation_id);
          const isFinal = request.status === "done" || request.status === "failed";
          const wasFinal = before?.status === "done" || before?.status === "failed";
          if (!before) {
            toastRef.current(`Sent to @${targetLabel(request)}; the reply arrives in the Hub`, true);
          } else if (isFinal && !wasFinal) {
            if (request.status === "failed" && request.error === "cancelled") {
              toastRef.current(`Cancelled the request to @${targetLabel(request)}`, true);
            } else {
              toastRef.current(
                request.status === "done"
                  ? `@${targetLabel(request)} replied`
                  : `@${targetLabel(request)} failed: ${request.error ?? "unknown error"}`,
                request.status === "done"
              );
            }
          }
          return { ...base, requests: upsertRequest(base.requests, request) };
        });
        break;
      }
      case "peer_tokens": {
        const tokens = msg.tokens;
        setOverview((prev) => ({ ...(prev ?? emptyOverview()), tokens }));
        break;
      }
      case "peer_token_created": {
        const { token, secret } = msg;
        if (!secret) break;
        setOverview((prev) => {
          const base = prev ?? emptyOverview();
          return { ...base, tokens: [token, ...base.tokens.filter((t) => t.id !== token.id)] };
        });
        setCreatedSecret({ token, secret });
        break;
      }
      default:
        break;
    }
  }, []);

  const knownHosts = useMemo(() => {
    const names = new Set(hostNames.map((h) => h.toLowerCase()));
    for (const h of overview?.hosts ?? []) names.add(h.name.toLowerCase());
    return Array.from(names);
  }, [hostNames, overview]);

  return useMemo(
    () => ({
      hubOpen,
      setHubOpen,
      overview,
      loading,
      refresh,
      send,
      createToken,
      revokeToken,
      cancelRequest,
      createdSecret,
      clearSecret,
      knownHosts,
      handleHubFrame,
    }),
    [
      hubOpen,
      setHubOpen,
      overview,
      loading,
      refresh,
      send,
      createToken,
      revokeToken,
      cancelRequest,
      createdSecret,
      clearSecret,
      knownHosts,
      handleHubFrame,
    ]
  );
}
