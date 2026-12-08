import React, { useState } from "react";
import { CheckCircle2, History, Plus, RefreshCw, Search, X, XCircle } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect } from "@/components/ui/input";
import { formatDateTime } from "@/lib/format";
import { useHespa } from "@/lib/store";
import type { MemoryFact } from "@/lib/types";
import { cn } from "@/lib/utils";

export function MemoryView() {
  const {
    bots,
    memoryFacts,
    memoryStats,
    memoryRecalled,
    memoryHistory,
    clearMemorySearch,
    autoConfirmMemory,
    autoConfirmEvolution,
    setAutoConfirm,
    sendFrame,
    showToast,
  } = useHespa();

  const [query, setQuery] = useState("");
  const [asOf, setAsOf] = useState("");
  const [createOpen, setCreateOpen] = useState(false);
  const [subject, setSubject] = useState("");
  const [predicate, setPredicate] = useState("");
  const [objectVal, setObjectVal] = useState("");
  const [botId, setBotId] = useState("");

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
            <span className="font-mono text-xs text-sky-500 dark:text-sky-400">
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
            <Badge variant={fact.epistemic === "confirmed" ? "success" : "warning"}>
              {fact.epistemic}
            </Badge>
            {invalidated && <Badge variant="destructive">invalidated</Badge>}
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
            valid from {formatDateTime(fact.valid_from)}
            {fact.valid_until ? ` · until ${formatDateTime(fact.valid_until)}` : ""}
            {` · ${fact.access_count} recalls`}
          </span>
          <div className="flex items-center gap-1.5">
            {fact.epistemic !== "confirmed" && !invalidated && (
              <Button
                variant="success"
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
            <Badge variant="success">confirmed {memoryStats.confirmed_facts}</Badge>
            <Badge variant="warning">inferred {memoryStats.inferred_facts}</Badge>
            <Badge variant="secondary">recalls {memoryStats.total_recalls}</Badge>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              variant={autoConfirmMemory ? "success" : "outline"}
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
              Refresh
            </Button>
            <Button variant="default" size="sm" onClick={() => setCreateOpen(true)}>
              <Plus className="h-3.5 w-3.5" />
              Remember Fact
            </Button>
          </div>
        </div>

        <form onSubmit={handleRecall} className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-[200px] flex-1">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-muted-foreground" />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="ACT-R hybrid recall query…"
              className="pl-8"
            />
          </div>
          <Input
            type="datetime-local"
            value={asOf}
            onChange={(e) => setAsOf(e.target.value)}
            title="Optional bi-temporal point-in-time (as-of)"
            className="w-auto font-mono text-xs"
          />
          <Button type="submit" variant="secondary" size="sm">
            Recall
          </Button>
          {(memoryRecalled || memoryHistory) && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => {
                setQuery("");
                setAsOf("");
                clearMemorySearch();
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
          {memoryHistory ? (
            <>
              <div className="text-xs font-medium text-muted-foreground">
                Timeline history for <span className="text-foreground">{memoryHistory.subject}</span>
              </div>
              {memoryHistory.facts.length === 0 ? (
                <div className="py-12 text-center text-xs text-muted-foreground">
                  No historical facts found.
                </div>
              ) : (
                memoryHistory.facts.map((f) => renderFactCard(f))
              )}
            </>
          ) : memoryRecalled ? (
            memoryRecalled.length === 0 ? (
              <div className="py-12 text-center text-xs text-muted-foreground">
                No matching facts recalled.
              </div>
            ) : (
              memoryRecalled.map((hit) => renderFactCard(hit.fact, hit.score, hit.hop_distance))
            )
          ) : memoryFacts.length === 0 ? (
            <div className="py-16 text-center text-xs text-muted-foreground">
              No cognitive memory facts recorded yet.
            </div>
          ) : (
            memoryFacts.map((f) => renderFactCard(f))
          )}
        </div>
      </div>

      {/* Remember Dialog */}
      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Remember Semantic Fact</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleRemember} className="space-y-3">
            <div className="space-y-1">
              <label className="text-xs font-medium">Subject</label>
              <Input
                required
                value={subject}
                onChange={(e) => setSubject(e.target.value)}
                placeholder="deploy"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">Predicate</label>
              <Input
                required
                value={predicate}
                onChange={(e) => setPredicate(e.target.value)}
                placeholder="target_region"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">Object</label>
              <Input
                required
                value={objectVal}
                onChange={(e) => setObjectVal(e.target.value)}
                placeholder="eu-central-1"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">Scope</label>
              <NativeSelect value={botId} onChange={(e) => setBotId(e.target.value)}>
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
