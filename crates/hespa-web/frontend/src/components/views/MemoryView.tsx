import React, { useMemo, useState } from "react";
import {
  Brain,
  CheckCircle2,
  Download,
  History,
  MessageSquareText,
  ListChecks,
  Plus,
  RefreshCw,
  Search,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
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
import { Input, NativeSelect } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { EmptyState, LoadingState } from "@/components/ui/states";
import { formatDateTime } from "@/lib/format";
import { useHespa } from "@/lib/store";
import type { MemoryFact, MemoryExportFormat, MemoryReviewReason } from "@/lib/types";
import { cn } from "@/lib/utils";

export function MemoryView() {
  const {
    bots,
    memoryFacts,
    memoryStats,
    memoryRecalled,
    memoryHistory,
    clearMemorySearch,
    memoryReview,
    setMemoryReview,
    autoConfirmMemory,
    autoConfirmEvolution,
    setAutoConfirm,
    sendFrame,
    showToast,
    loadedLists,
    sessionsByBot,
    jumpToSeq,
  } = useHespa();

  /** Thread lookup for the "source" link of a fact (the session it was learned in). */
  const sessionIndex = useMemo(() => {
    const out = new Map<string, { botId: string; title: string }>();
    for (const [botId, sessions] of Object.entries(sessionsByBot)) {
      for (const s of sessions) out.set(s.id, { botId, title: s.title });
    }
    return out;
  }, [sessionsByBot]);

  const renderSource = (fact: MemoryFact) => {
    const sid = fact.source_session_id;
    if (!sid) return null;
    const session = sessionIndex.get(sid);
    if (!session) {
      return (
        <span
          className="font-mono text-[11px] text-muted-foreground/70"
          title="The thread this fact came from no longer exists"
        >
          · from a deleted thread
        </span>
      );
    }
    const seq = fact.source_seq ?? null;
    const label = `${session.title || "thread"}${seq != null ? ` · #${seq}` : ""}`;
    return (
      <button
        type="button"
        className="inline-flex max-w-[16rem] items-center gap-1 truncate font-mono text-[11px] text-muted-foreground underline-offset-2 hover:text-foreground hover:underline cursor-pointer"
        title="Open the message this fact was learned from"
        data-testid="memory-fact-source"
        onClick={() => jumpToSeq(session.botId, sid, seq ?? 0)}
      >
        <MessageSquareText className="h-3 w-3 shrink-0" />
        <span className="truncate">from {label}</span>
      </button>
    );
  };

  const [query, setQuery] = useState("");
  const [asOf, setAsOf] = useState("");
  const [createOpen, setCreateOpen] = useState(false);
  const [subject, setSubject] = useState("");
  const [predicate, setPredicate] = useState("");
  const [objectVal, setObjectVal] = useState("");
  const [botId, setBotId] = useState("");
  const [forgetTarget, setForgetTarget] = useState<MemoryFact | null>(null);
  const [exportOpen, setExportOpen] = useState(false);

  const requestExport = (format: MemoryExportFormat) => {
    setExportOpen(false);
    sendFrame({ type: "export_memory", bot_id: null, include_invalidated: true, format });
  };

  const requestReview = () => {
    clearMemorySearch();
    sendFrame({ type: "review_memory", bot_id: null });
  };

  const confirmForget = () => {
    if (!forgetTarget) return;
    sendFrame({ type: "forget_memory", fact_id: forgetTarget.id, confirm: true });
    setForgetTarget(null);
  };

  const resolveReviewItem = (factId: string) => {
    if (!memoryReview) return;
    setMemoryReview({
      ...memoryReview,
      items: memoryReview.items.filter((i) => i.fact.id !== factId),
    });
  };

  const embeddings = memoryStats.embeddings?.enabled ? memoryStats.embeddings : null;

  const handleRecall = (e: React.FormEvent) => {
    e.preventDefault();
    if (!query.trim()) {
      clearMemorySearch();
      sendFrame({ type: "list_memory", bot_id: null, include_invalidated: false, limit: 80 });
      return;
    }
    const asOfIso = asOf ? new Date(asOf).toISOString() : null;
    sendFrame({
      type: "recall_memory",
      query: query.trim(),
      bot_id: null,
      as_of: asOfIso,
      limit: 25,
    });
  };

  const handleRemember = (e: React.FormEvent) => {
    e.preventDefault();
    if (!subject.trim() || !predicate.trim() || !objectVal.trim()) return;
    sendFrame({
      type: "remember_memory",
      spec: {
        bot_id: botId || null,
        subject: subject.trim(),
        predicate: predicate.trim(),
        object: objectVal.trim(),
        epistemic: "confirmed",
      },
    });
    setSubject("");
    setPredicate("");
    setObjectVal("");
    setCreateOpen(false);
    showToast("Memory fact stored", true);
  };

  const renderFactCard = (fact: MemoryFact, score?: number, hop?: number) => {
    const invalidated = Boolean(fact.valid_until);
    return (
      <div
        key={fact.id}
        className={`rounded-xl border border-border bg-card p-3.5 space-y-2 ${invalidated ? "opacity-60" : ""}`}
      >
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex flex-wrap items-baseline gap-1.5 text-[13.5px]">
            <span className="font-semibold text-foreground">{fact.subject}</span>
            <span className="font-mono text-xs text-muted-foreground">
              {fact.predicate}
            </span>
            <span className="text-foreground">{fact.object}</span>
          </div>
          <div className="flex items-center gap-1.5">
            {score != null && (
              <Badge variant="outline">
                {score.toFixed(2)} {hop === 1 ? "· 1-hop" : ""}
              </Badge>
            )}
            <Badge variant={fact.epistemic === "confirmed" ? "outline" : "warning"}>
              {fact.epistemic}
            </Badge>
            {invalidated && <Badge variant="destructive">invalidated</Badge>}
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <span className="flex min-w-0 flex-wrap items-center gap-x-1.5 font-mono text-[11px] text-muted-foreground tabular-nums">
            <span>
              valid from {formatDateTime(fact.valid_from)}
              {fact.valid_until ? ` · until ${formatDateTime(fact.valid_until)}` : ""}
              {` · ${fact.access_count} recalls`}
            </span>
            {renderSource(fact)}
          </span>
          <div className="flex items-center gap-1.5">
            {fact.epistemic !== "confirmed" && !invalidated && (
              <Button
                variant="outline"
                size="xs"
                onClick={() => sendFrame({ type: "confirm_memory", fact_id: fact.id })}
              >
                <CheckCircle2 className="h-3 w-3" />
                Confirm
              </Button>
            )}
            <Button
              variant="ghost"
              size="xs"
              onClick={() =>
                sendFrame({ type: "memory_history", subject: fact.subject, predicate: null })
              }
            >
              <History className="h-3 w-3" />
              History
            </Button>
            {!invalidated && (
              <Button
                variant="ghost"
                size="xs"
                className="hover:text-destructive"
                onClick={() =>
                  sendFrame({
                    type: "invalidate_memory",
                    fact_id: fact.id,
                    reason: "invalidated from web UI",
                  })
                }
              >
                <XCircle className="h-3 w-3" />
                Invalidate
              </Button>
            )}
            <Button
              variant="ghost"
              size="xs"
              className="hover:text-destructive"
              aria-label="Delete permanently"
              title="Delete permanently (incl. history)"
              onClick={() => setForgetTarget(fact)}
            >
              <Trash2 className="h-3 w-3" />
            </Button>
          </div>
        </div>
      </div>
    );
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Stats + Recall Bar */}
      <div className="border-b border-border px-4 py-3.5 sm:px-6 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2 font-mono text-xs text-muted-foreground tabular-nums">
            <Badge variant="outline">active {memoryStats.active_facts}</Badge>
            <Badge variant="outline">confirmed {memoryStats.confirmed_facts}</Badge>
            <Badge variant="outline">inferred {memoryStats.inferred_facts}</Badge>
            <Badge variant="secondary">recalls {memoryStats.total_recalls}</Badge>
            {embeddings && (
              <Badge
                variant={embeddings.last_error ? "warning" : "outline"}
                title={
                  embeddings.last_error
                    ? `Embeddings: ${embeddings.last_error}`
                    : `Embeddings model ${embeddings.model ?? ""}`
                }
              >
                embeddings {embeddings.embedded_facts}/
                {embeddings.embedded_facts + embeddings.pending_facts}
              </Badge>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              aria-pressed={autoConfirmMemory}
              onClick={() => setAutoConfirm(!autoConfirmMemory, autoConfirmEvolution)}
              title="Automatically confirm trusted bot memories & USER.md updates"
            >
              <span
                className={cn(
                  "h-1.5 w-1.5 rounded-full",
                  autoConfirmMemory ? "bg-emerald-500" : "bg-muted-foreground/50"
                )}
              />
              Auto-confirm: {autoConfirmMemory ? "ON" : "OFF"}
            </Button>
            <Button
              variant="outline"
              size="sm"
              aria-label="Refresh"
              onClick={() => {
                clearMemorySearch();
                sendFrame({
                  type: "list_memory",
                  bot_id: null,
                  include_invalidated: false,
                  limit: 80,
                });
              }}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">Refresh</span>
            </Button>
            <Button variant="outline" size="sm" onClick={requestReview} aria-label="Review">
              <ListChecks className="h-3.5 w-3.5" />
              <span className="hidden sm:inline">Review</span>
            </Button>
            <Popover open={exportOpen} onOpenChange={setExportOpen}>
              <PopoverTrigger asChild>
                <Button variant="outline" size="sm" aria-label="Export">
                  <Download className="h-3.5 w-3.5" />
                  <span className="hidden sm:inline">Export</span>
                </Button>
              </PopoverTrigger>
              <PopoverContent align="end" className="w-56 p-1.5">
                <button
                  type="button"
                  className="w-full rounded-md px-2.5 py-1.5 text-left text-xs hover:bg-accent"
                  onClick={() => requestExport("markdown")}
                >
                  Markdown (readable)
                </button>
                <button
                  type="button"
                  className="w-full rounded-md px-2.5 py-1.5 text-left text-xs hover:bg-accent"
                  onClick={() => requestExport("json")}
                >
                  JSON (full, incl. history)
                </button>
              </PopoverContent>
            </Popover>
            <Button variant="default" size="sm" onClick={() => setCreateOpen(true)}>
              <Plus className="h-3.5 w-3.5" />
              Remember Fact
            </Button>
          </div>
        </div>

        <form onSubmit={handleRecall} className="flex flex-wrap items-center gap-2">
          <div className="relative w-full sm:w-auto sm:min-w-[200px] sm:flex-1">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-muted-foreground" />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search remembered facts…"
              aria-label="Recall query"
              className="pl-8"
            />
          </div>
          <label className="flex min-w-0 flex-1 items-center gap-1.5 text-xs text-muted-foreground sm:flex-none">
            <span className="shrink-0">As of</span>
            <Input
              type="datetime-local"
              value={asOf}
              onChange={(e) => setAsOf(e.target.value)}
              title="Optional: show facts as they were known at this time"
              className="min-w-0 flex-1 font-mono text-xs sm:w-auto sm:flex-none"
            />
          </label>
          <Button type="submit" variant="secondary" size="sm">
            Recall
          </Button>
          {(memoryRecalled || memoryHistory || memoryReview) && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => {
                setQuery("");
                setAsOf("");
                clearMemorySearch();
                setMemoryReview(null);
              }}
            >
              <X className="h-3.5 w-3.5" />
              Clear
            </Button>
          )}
        </form>
      </div>

      {/* Facts List */}
      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6">
        <div className="mx-auto max-w-4xl space-y-2.5">
          {memoryReview && !memoryHistory && !memoryRecalled ? (
            <>
              <div className="flex flex-wrap items-baseline justify-between gap-2 text-xs text-muted-foreground">
                <span className="font-medium">
                  Memory review · {memoryReview.items.length} to check of{" "}
                  {memoryReview.scanned_facts} active facts
                </span>
                <span className="font-mono text-[11px] tabular-nums">
                  stale after {memoryReview.stale_after_days} days ·{" "}
                  {formatDateTime(memoryReview.generated_at)}
                </span>
              </div>
              {memoryReview.items.length === 0 ? (
                <EmptyState compact icon={ListChecks} title="Nothing to review" hint="Memory looks consistent." />
              ) : (
                memoryReview.items.map((item) => (
                  <div
                    key={`${item.reason}-${item.fact.id}`}
                    className="space-y-2 rounded-xl border border-border bg-card p-3.5"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="flex flex-wrap items-baseline gap-1.5 text-[13.5px]">
                        <span className="font-semibold text-foreground">{item.fact.subject}</span>
                        <span className="font-mono text-xs text-muted-foreground">
                          {item.fact.predicate}
                        </span>
                        <span className="text-foreground">{item.fact.object}</span>
                      </div>
                      <Badge variant={REVIEW_VARIANT[item.reason]}>
                        {REVIEW_LABEL[item.reason]}
                      </Badge>
                    </div>
                    <div className="flex flex-wrap items-center gap-x-1.5 text-xs text-muted-foreground">
                      <span>{item.detail}</span>
                      {renderSource(item.fact)}
                    </div>
                    <div className="flex flex-wrap justify-end gap-1.5">
                      <Button
                        variant="success"
                        size="xs"
                        onClick={() => {
                          sendFrame({ type: "confirm_memory", fact_id: item.fact.id });
                          resolveReviewItem(item.fact.id);
                        }}
                      >
                        <CheckCircle2 className="h-3 w-3" />
                        Keep
                      </Button>
                      <Button
                        variant="ghost"
                        size="xs"
                        onClick={() => {
                          sendFrame({
                            type: "invalidate_memory",
                            fact_id: item.fact.id,
                            reason: "outdated (memory review)",
                          });
                          resolveReviewItem(item.fact.id);
                        }}
                      >
                        <XCircle className="h-3 w-3" />
                        Outdated
                      </Button>
                      <Button
                        variant="ghost"
                        size="xs"
                        className="hover:text-destructive"
                        onClick={() => setForgetTarget(item.fact)}
                      >
                        <Trash2 className="h-3 w-3" />
                        Delete
                      </Button>
                    </div>
                  </div>
                ))
              )}
            </>
          ) : memoryHistory ? (
            <>
              <div className="text-xs font-medium text-muted-foreground">
                Timeline history for <span className="text-foreground">{memoryHistory.subject}</span>
              </div>
              {memoryHistory.facts.length === 0 ? (
                <EmptyState compact icon={History} title="No historical facts found" />
              ) : (
                memoryHistory.facts.map((f) => renderFactCard(f))
              )}
            </>
          ) : memoryRecalled ? (
            memoryRecalled.length === 0 ? (
              <EmptyState compact icon={Search} title="No matching facts recalled" hint="Try a broader query or clear the as-of time." />
            ) : (
              memoryRecalled.map((hit) => renderFactCard(hit.fact, hit.score, hit.hop_distance))
            )
          ) : !loadedLists.has("memory") ? (
            <LoadingState label="Loading memory…" />
          ) : memoryFacts.length === 0 ? (
            <EmptyState
              icon={Brain}
              title="No memory facts yet"
              hint="Bots remember durable facts as they work. Add one by hand to seed what every bot should know."
              action={
                <Button variant="outline" size="sm" onClick={() => setCreateOpen(true)}>
                  <Plus className="h-3.5 w-3.5" />
                  Remember Fact
                </Button>
              }
            />
          ) : (
            memoryFacts.map((f) => renderFactCard(f))
          )}
        </div>
      </div>

      {/* Permanent delete confirmation */}
      <Dialog open={forgetTarget != null} onOpenChange={(open) => !open && setForgetTarget(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete permanently?</DialogTitle>
            <DialogDescription>
              Removes the fact, every earlier and later version, its access log, embeddings and
              audit mentions. This cannot be undone. Use Invalidate to keep the history instead.
            </DialogDescription>
          </DialogHeader>
          {forgetTarget && (
            <div className="rounded-lg border border-border bg-muted/30 px-3 py-2 text-[13px]">
              <span className="font-semibold">{forgetTarget.subject}</span>{" "}
              <span className="font-mono text-xs text-muted-foreground">
                {forgetTarget.predicate}
              </span>{" "}
              {forgetTarget.object}
            </div>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setForgetTarget(null)}>
              Keep
            </Button>
            <Button type="button" variant="destructive" onClick={confirmForget}>
              <Trash2 className="h-3.5 w-3.5" />
              Delete permanently
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Remember Dialog */}
      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Remember Semantic Fact</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleRemember} className="space-y-3">
            <div className="space-y-1">
              <label htmlFor="memory-fact-subject" className="text-xs font-medium">
                Subject
              </label>
              <Input
                id="memory-fact-subject"
                required
                value={subject}
                onChange={(e) => setSubject(e.target.value)}
                placeholder="deploy"
              />
            </div>
            <div className="space-y-1">
              <label htmlFor="memory-fact-predicate" className="text-xs font-medium">
                Predicate
              </label>
              <Input
                id="memory-fact-predicate"
                required
                value={predicate}
                onChange={(e) => setPredicate(e.target.value)}
                placeholder="target_region"
              />
            </div>
            <div className="space-y-1">
              <label htmlFor="memory-fact-object" className="text-xs font-medium">
                Object
              </label>
              <Input
                id="memory-fact-object"
                required
                value={objectVal}
                onChange={(e) => setObjectVal(e.target.value)}
                placeholder="eu-central-1"
              />
            </div>
            <div className="space-y-1">
              <label htmlFor="memory-fact-scope" className="text-xs font-medium">
                Scope
              </label>
              <NativeSelect
                id="memory-fact-scope"
                value={botId}
                onChange={(e) => setBotId(e.target.value)}
              >
                <option value="">Shared across all bots</option>
                {bots.map((b) => (
                  <option key={b.id} value={b.id}>
                    Bot: {b.name}
                  </option>
                ))}
              </NativeSelect>
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                Save Fact
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}

const REVIEW_LABEL: Record<MemoryReviewReason, string> = {
  contradiction: "Contradiction",
  low_confidence: "Low confidence",
  stale: "Stale",
};

const REVIEW_VARIANT: Record<MemoryReviewReason, "destructive" | "warning" | "secondary"> = {
  contradiction: "destructive",
  low_confidence: "warning",
  stale: "secondary",
};
