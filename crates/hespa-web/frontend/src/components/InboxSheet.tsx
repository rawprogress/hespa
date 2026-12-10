import { useEffect } from "react";
import { Check, FileText, Inbox, KeyRound, RefreshCw, X } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/controls";
import { Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/ui/sheet";
import { EmptyState } from "@/components/ui/states";
import { formatDateTime } from "@/lib/format";
import { useHespa } from "@/lib/store";
import { channelLabel } from "@/lib/channels";
import type { ChannelPairingCode } from "@/lib/types";

function PairingRequestsSection({
  codes,
  onApprove,
  onReject,
  onRefresh,
  showEmpty,
}: {
  codes: ChannelPairingCode[];
  onApprove: (code: string) => void;
  onReject: (code: string) => void;
  onRefresh: () => void;
  showEmpty: boolean;
}) {
  if (codes.length === 0 && !showEmpty) return null;

  return (
    <section className="space-y-2">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
          <KeyRound className="h-3.5 w-3.5" />
          <span>Channel Pairing Requests</span>
          {codes.length > 0 && (
            <span className="rounded-full bg-primary/15 px-1.5 py-0.2 font-mono text-[10px] font-semibold text-foreground tabular-nums">
              {codes.length}
            </span>
          )}
        </div>
        <Button variant="ghost" size="xs" onClick={onRefresh} title="Refresh pairing codes">
          <RefreshCw className="h-3 w-3" />
          Refresh
        </Button>
      </div>

      {codes.length === 0 ? (
        <EmptyState
          compact
          icon={KeyRound}
          title="No pairing requests"
          hint="When someone DMs a channel bot for the first time, their pairing code shows up here."
        />
      ) : (
        <div className="space-y-2">
          {codes.map((req) => (
            <div
              key={req.code}
              className="rounded-xl border border-border bg-card p-3.5 space-y-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2 min-w-0">
                  <Badge variant="secondary" className="text-foreground">
                    {channelLabel(req.channel)}
                  </Badge>
                  <span className="rounded-md border border-border bg-muted/60 px-2 py-0.5 font-mono text-xs font-semibold tracking-widest text-foreground">
                    {req.code}
                  </span>
                </div>
                <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                  exp {formatDateTime(req.expires_at)}
                </span>
              </div>

              <div className="flex items-center justify-between gap-2 text-xs">
                <span className="truncate font-medium text-foreground">
                  {req.display_name || "Unknown requester"}
                </span>
                <span className="truncate font-mono text-[11px] text-muted-foreground">
                  {req.external_id}
                </span>
              </div>

              <div className="flex items-center gap-2 pt-0.5">
                <Button
                  variant="success"
                  size="xs"
                  onClick={() => onApprove(req.code)}
                >
                  <Check className="h-3 w-3" />
                  Approve
                </Button>
                <Button
                  variant="destructive"
                  size="xs"
                  onClick={() => onReject(req.code)}
                >
                  <X className="h-3 w-3" />
                  Reject
                </Button>
              </div>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

export function InboxSheet() {
  const {
    inboxOpen,
    setInboxOpen,
    postfach,
    proposals,
    pairingCodes,
    approvePairingCode,
    rejectPairingCode,
    bots,
    sendFrame,
    selectSession,
    inboxTab: tab,
    setInboxTab,
  } = useHespa();
  const setTab = (value: string) => {
    if (value === "postfach" || value === "pairing" || value === "proposals") setInboxTab(value);
  };

  useEffect(() => {
    if (inboxOpen) {
      sendFrame({ type: "list_pairing_codes" }, { silent: true });
    }
  }, [inboxOpen, sendFrame]);

  const unreadCount = postfach.filter((x) => !x.read).length;
  const pendingCount = proposals.filter((p) => p.status === "pending").length;
  const pairingCount = pairingCodes.length;

  const refreshPairing = () => {
    sendFrame({ type: "list_pairing_codes" });
  };

  return (
    <Sheet open={inboxOpen} onOpenChange={setInboxOpen}>
      <SheetContent side="right">
        <div className="flex h-full flex-col">
          <div className="border-b border-border px-5 py-4 pr-10">
            <SheetTitle className="text-sm font-semibold text-foreground">
              Inbox, Pairing & Proposals
            </SheetTitle>
            <SheetDescription className="text-xs text-muted-foreground">
              Proactive Inbox digests, channel DM pairing approvals (Telegram, Discord, Slack,
              Matrix, Signal, Email), and USER.md proposals
            </SheetDescription>
          </div>

          <Tabs value={tab} onValueChange={setTab} className="flex min-h-0 flex-1 flex-col p-4">
            <TabsList className="grid w-full grid-cols-3">
              <TabsTrigger value="postfach">
                Digests {unreadCount > 0 ? `(${unreadCount})` : ""}
              </TabsTrigger>
              <TabsTrigger value="pairing">
                Pairing {pairingCount > 0 ? `(${pairingCount})` : ""}
              </TabsTrigger>
              <TabsTrigger value="proposals">
                USER.md {pendingCount > 0 ? `(${pendingCount})` : ""}
              </TabsTrigger>
            </TabsList>

            <TabsContent value="postfach" className="min-h-0 flex-1 overflow-y-auto pt-2 space-y-3">
              {pairingCount > 0 && (
                <div className="pb-2 border-b border-border">
                  <PairingRequestsSection
                    codes={pairingCodes}
                    onApprove={approvePairingCode}
                    onReject={rejectPairingCode}
                    onRefresh={refreshPairing}
                    showEmpty={false}
                  />
                </div>
              )}

              {postfach.length === 0 ? (
                <EmptyState
                  compact
                  icon={Inbox}
                  title="No digests yet"
                  hint="Routines that deliver to the inbox, like a morning brief or evening digest, post here."
                />
              ) : (
                postfach.map((item) => {
                  const bot = bots.find((b) => b.id === item.bot_id);
                  return (
                    <div
                      key={item.id}
                      className={`rounded-xl border border-border bg-card p-3.5 space-y-2 ${
                        item.read ? "opacity-65" : ""
                      }`}
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="text-xs font-semibold text-foreground">{item.title}</div>
                        <span className="font-mono text-[10.5px] text-muted-foreground tabular-nums">
                          {formatDateTime(item.created_at)}
                        </span>
                      </div>
                      <p className="text-xs text-muted-foreground whitespace-pre-wrap">
                        {item.summary}
                      </p>
                      <div className="flex items-center gap-2 pt-0.5">
                        {bot && <Badge variant="outline">{bot.name}</Badge>}
                        {item.session_id && (
                          <Button
                            variant="outline"
                            size="xs"
                            onClick={() => {
                              selectSession(item.bot_id, item.session_id!);
                              setInboxOpen(false);
                            }}
                          >
                            Open Thread
                          </Button>
                        )}
                        {!item.read && (
                          <Button
                            variant="ghost"
                            size="xs"
                            onClick={() =>
                              sendFrame({ type: "mark_postfach_read", item_id: item.id })
                            }
                          >
                            Mark read
                          </Button>
                        )}
                      </div>
                    </div>
                  );
                })
              )}
            </TabsContent>

            <TabsContent value="pairing" className="min-h-0 flex-1 overflow-y-auto pt-2 space-y-2.5">
              <PairingRequestsSection
                codes={pairingCodes}
                onApprove={approvePairingCode}
                onReject={rejectPairingCode}
                onRefresh={refreshPairing}
                showEmpty={true}
              />
            </TabsContent>

            <TabsContent
              value="proposals"
              className="min-h-0 flex-1 overflow-y-auto pt-2 space-y-2.5"
            >
              {proposals.length === 0 ? (
                <EmptyState
                  compact
                  icon={FileText}
                  title="No USER.md proposals"
                  hint="Bots propose edits to your USER.md profile here for you to accept or reject."
                />
              ) : (
                proposals.map((p) => (
                  <div
                    key={p.id}
                    className="rounded-xl border border-border bg-card p-3.5 space-y-2.5"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <Badge
                        variant={
                          p.status === "approved"
                            ? "success"
                            : p.status === "rejected"
                              ? "destructive"
                              : "warning"
                        }
                      >
                        {p.status}
                      </Badge>
                      <span className="font-mono text-[10.5px] text-muted-foreground">
                        {formatDateTime(p.created_at)}
                      </span>
                    </div>
                    <div className="rounded-lg border border-border bg-muted/50 p-2.5 text-xs text-foreground whitespace-pre-wrap">
                      {p.proposed_text}
                    </div>
                    {p.reason && <p className="text-xs text-muted-foreground">{p.reason}</p>}
                    {p.status === "pending" && (
                      <div className="flex items-center gap-2">
                        <Button
                          variant="success"
                          size="xs"
                          onClick={() =>
                            sendFrame({
                              type: "resolve_proposal",
                              proposal_id: p.id,
                              approve: true,
                            })
                          }
                        >
                          <Check className="h-3 w-3" />
                          Approve
                        </Button>
                        <Button
                          variant="destructive"
                          size="xs"
                          onClick={() =>
                            sendFrame({
                              type: "resolve_proposal",
                              proposal_id: p.id,
                              approve: false,
                            })
                          }
                        >
                          <X className="h-3 w-3" />
                          Reject
                        </Button>
                      </div>
                    )}
                  </div>
                ))
              )}
            </TabsContent>
          </Tabs>
        </div>
      </SheetContent>
    </Sheet>
  );
}
