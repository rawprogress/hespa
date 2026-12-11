import { useState } from "react";
import {
  Check,
  Circle,
  CircleDot,
  Copy,
  KeyRound,
  LoaderCircle,
  Network,
  RefreshCw,
  Send,
  Trash2,
  TriangleAlert,
  X,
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
import { Input, Textarea } from "@/components/ui/input";
import { copyToClipboard, formatDateTime } from "@/lib/format";
import { bridgeConflicts, bridgeLabel, targetLabel } from "@/lib/hub";
import { useHespa } from "@/lib/store";
import type { HubRequest, PeerScope } from "@/lib/types";

function SectionTitle({ children }: { children: React.ReactNode }) {
  return (
    <h3 className="text-xs font-medium text-muted-foreground">
      {children}
    </h3>
  );
}

function StatusBadge({ status }: { status: HubRequest["status"] }) {
  const variant =
    status === "done"
      ? "success"
      : status === "failed"
        ? "destructive"
        : status === "running"
          ? "info"
          : "secondary";
  return <Badge variant={variant}>{status}</Badge>;
}

function RequestRow({
  req,
  onReply,
  onCancel,
}: {
  req: HubRequest;
  onReply: (target: string) => void;
  onCancel: (req: HubRequest) => void;
}) {
  const body = req.reply ?? (req.error ? `Failed: ${req.error}` : null);
  const open = req.status === "queued" || req.status === "running";
  return (
    <li className="rounded-md border border-border px-3 py-2">
      <div className="flex items-center gap-2 text-sm">
        <StatusBadge status={req.status} />
        <button
          type="button"
          className="font-medium hover:underline"
          title="Send another message to this bot"
          onClick={() => onReply(targetLabel(req))}
        >
          @{targetLabel(req)}
        </button>
        <span className="ml-auto text-xs text-muted-foreground">{formatDateTime(req.created_at)}</span>
        {open && (
          <Button
            size="xs"
            variant="ghost"
            aria-label={`Cancel the request to @${targetLabel(req)}`}
            title="Cancel this request"
            onClick={() => onCancel(req)}
          >
            <X className="h-3.5 w-3.5" />
          </Button>
        )}
      </div>
      <p className="mt-1 line-clamp-2 text-xs text-muted-foreground">{req.text}</p>
      {body ? (
        <p className="mt-1.5 whitespace-pre-wrap break-words text-sm">{body}</p>
      ) : (
        <p className="mt-1.5 text-xs text-muted-foreground">
          Reply goes to {req.origin ?? "the Inbox"}
        </p>
      )}
    </li>
  );
}

export function HubDialog() {
  const { hub, confirmAction, showToast } = useHespa();
  const {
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
  } = hub;
  const [target, setTarget] = useState("");
  const [text, setText] = useState("");
  const [tokenName, setTokenName] = useState("");
  const [allowMessage, setAllowMessage] = useState(true);

  const submit = () => {
    if (send(target, text)) setText("");
  };
  const submitToken = () => {
    if (!tokenName.trim()) {
      showToast("Name the token after the peer that will use it", false);
      return;
    }
    const scopes: PeerScope[] = allowMessage ? ["read", "message"] : ["read"];
    createToken(tokenName, scopes);
    setTokenName("");
  };

  const conflicts = overview ? bridgeConflicts(overview.bridges) : [];

  return (
    <Dialog open={hubOpen} onOpenChange={setHubOpen}>
      <DialogContent className="max-w-2xl grid-cols-[minmax(0,1fr)]">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Network className="h-5 w-5" />
            Hub{overview?.host_name ? ` · ${overview.host_name}` : ""}
            <Button
              size="xs"
              variant="ghost"
              className="ml-auto"
              onClick={refresh}
              aria-label="Refresh"
              disabled={loading}
            >
              {loading ? (
                <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <RefreshCw className="h-3.5 w-3.5" />
              )}
            </Button>
          </DialogTitle>
          <DialogDescription>
            Talk to bots on your other hosts as <code>@bot@host</code>, here or from Telegram,
            Discord and Slack. Replies come back to where you asked.
          </DialogDescription>
        </DialogHeader>

        <section className="space-y-2">
          <SectionTitle>Send</SectionTitle>
          <div className="flex gap-2">
            <Input
              value={target}
              onChange={(e) => setTarget(e.target.value)}
              placeholder="bot@host"
              className="w-44"
              aria-label="Bot and host"
            />
            <Textarea
              value={text}
              onChange={(e) => setText(e.target.value)}
              placeholder="Message"
              rows={1}
              className="min-h-9 flex-1"
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  submit();
                }
              }}
            />
            <Button onClick={submit} disabled={!target.trim() || !text.trim()}>
              <Send className="h-4 w-4" />
              Send
            </Button>
          </div>
        </section>

        <section className="space-y-2">
          <SectionTitle>Peers</SectionTitle>
          {!overview || overview.hosts.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              {overview ? (
                <>
                  No peers registered. Add one under Remote Hosts or with{" "}
                  <code>hespa host add</code>.
                </>
              ) : (
                "Loading…"
              )}
            </p>
          ) : (
            <ul className="space-y-1">
              {overview.hosts.map((h) => (
                <li key={h.name} className="flex items-center gap-2 text-sm">
                  {h.connected ? (
                    <CircleDot className="h-3.5 w-3.5 text-success" />
                  ) : (
                    <Circle className="h-3.5 w-3.5 text-muted-foreground" />
                  )}
                  <span className="font-medium">{h.name}</span>
                  <span className="truncate text-xs text-muted-foreground">
                    {h.connected
                      ? `${h.bots.length ? h.bots.join(", ") : "no bots"} · ${h.inbox_unread} unread`
                      : h.error ?? "not checked"}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </section>

        <section className="space-y-2">
          <SectionTitle>Requests</SectionTitle>
          {!overview || overview.requests.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              None yet. Type <code>@bot@host message</code> in the composer or use the form above.
            </p>
          ) : (
            <ul className="max-h-72 space-y-1.5 overflow-y-auto">
              {overview.requests.map((r) => (
                <RequestRow
                  key={r.correlation_id}
                  req={r}
                  onReply={setTarget}
                  onCancel={(req) =>
                    confirmAction({
                      title: `Cancel the request to @${targetLabel(req)}`,
                      description:
                        "Hespa stops waiting for the reply. If the peer already started the turn, it may still finish it there.",
                      confirmLabel: "Cancel request",
                      destructive: true,
                      onConfirm: () => cancelRequest(req.correlation_id),
                    })
                  }
                />
              ))}
            </ul>
          )}
        </section>

        {overview && overview.inbox.length > 0 && (
          <section className="space-y-2">
            <SectionTitle>Remote Inbox (unread)</SectionTitle>
            <ul className="max-h-40 space-y-1 overflow-y-auto">
              {overview.inbox.map((i) => (
                <li key={`${i.host}-${i.item.id}`} className="text-sm">
                  <span className="mr-2 text-xs font-medium text-muted-foreground">{i.host}</span>
                  <span className="font-medium">{i.item.title}</span>
                  <span className="text-muted-foreground"> — {i.item.summary}</span>
                </li>
              ))}
            </ul>
          </section>
        )}

        {overview && overview.bridges.length > 0 && (
          <section className="space-y-2">
            <SectionTitle>Channel bridges</SectionTitle>
            <ul className="space-y-1">
              {overview.bridges.map((c) => {
                const conflict = conflicts.some(
                  (x) => x.host === c.host && x.fingerprint === c.fingerprint
                );
                return (
                  <li
                    key={`${c.host}-${c.fingerprint}`}
                    className={`flex items-center gap-2 text-sm ${conflict ? "text-destructive" : ""}`}
                  >
                    {conflict && <TriangleAlert className="h-3.5 w-3.5" />}
                    <span className="font-mono text-xs">{bridgeLabel(c)}</span>
                  </li>
                );
              })}
            </ul>
            <p className="text-xs text-muted-foreground">
              One host runs each bot token; the others stand by and take over when it goes away.
            </p>
          </section>
        )}

        <section className="space-y-2">
          <SectionTitle>Peer tokens</SectionTitle>
          <p className="text-xs text-muted-foreground">
            For other Hespa daemons that should reach this one: <b>read</b> (bots, sessions,
            Needs-You, Inbox, bridge claims) and <b>message</b> (<code>@bot@host</code>). Shell,
            permission answers and configuration are never grantable.
          </p>
          {createdSecret && (
            <div className="space-y-1.5 rounded-md border border-border bg-secondary/50 p-3">
              <p className="text-sm">
                Token for <b>{createdSecret.token.name}</b> (shown once). On that host, put it in an
                env var and run <code>hespa host auth &lt;this-host&gt; --token-env …</code>.
              </p>
              <div className="flex items-center gap-2">
                <code className="flex-1 break-all text-xs">{createdSecret.secret}</code>
                <Button
                  size="xs"
                  variant="secondary"
                  onClick={() =>
                    void copyToClipboard(createdSecret.secret).then(() =>
                      showToast("Copied", true)
                    )
                  }
                >
                  <Copy className="h-3.5 w-3.5" />
                  Copy
                </Button>
                <Button size="xs" variant="ghost" onClick={clearSecret} aria-label="Done">
                  <X className="h-3.5 w-3.5" />
                </Button>
              </div>
            </div>
          )}
          {overview && overview.tokens.length > 0 && (
            <ul className="space-y-1">
              {overview.tokens.map((t) => (
                <li key={t.id} className="flex items-center gap-2 text-sm">
                  <KeyRound className="h-3.5 w-3.5 text-muted-foreground" />
                  <span className="font-medium">{t.name}</span>
                  <span className="font-mono text-xs text-muted-foreground">{t.id}</span>
                  {t.scopes.map((s) => (
                    <Badge key={s} variant="outline">
                      {s}
                    </Badge>
                  ))}
                  <span className="ml-auto text-xs text-muted-foreground">
                    {t.last_used_at ? `used ${formatDateTime(t.last_used_at)}` : "never used"}
                  </span>
                  <Button
                    size="xs"
                    variant="ghost"
                    aria-label={`Revoke the token for ${t.name}`}
                    onClick={() =>
                      confirmAction({
                        title: `Revoke the token for ${t.name}`,
                        description:
                          "The peer loses access right away; its open connections close within seconds.",
                        confirmLabel: "Revoke",
                        destructive: true,
                        onConfirm: () => revokeToken(t.id),
                      })
                    }
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </Button>
                </li>
              ))}
            </ul>
          )}
          <div className="flex items-center gap-2">
            <Input
              value={tokenName}
              onChange={(e) => setTokenName(e.target.value)}
              placeholder="Peer name (e.g. mini)"
              className="flex-1"
              aria-label="Peer name"
              onKeyDown={(e) => {
                if (e.key === "Enter") submitToken();
              }}
            />
            <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <Switch checked={allowMessage} onCheckedChange={setAllowMessage} />
              message
            </label>
            <Button variant="secondary" onClick={submitToken}>
              <Check className="h-4 w-4" />
              Create token
            </Button>
          </div>
        </section>
      </DialogContent>
    </Dialog>
  );
}
