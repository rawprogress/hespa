import React, { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Archive,
  ArchiveRestore,
  CheckCircle2,
  Download,
  LayoutGrid,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Save,
  Search,
  Trash2,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect, Textarea } from "@/components/ui/input";
import { formatDateTime, formatTokens } from "@/lib/format";
import { useHespa } from "@/lib/store";
import { isVaultDoc, KNOWLEDGE_VAULT_PREFIX } from "@/lib/knowledge";
import type { LibraryItemKind } from "@/lib/types";
import { CatalogPanel } from "@/components/views/CatalogPanel";

export function LibraryView() {
  const {
    libraryItems,
    libraryMeta,
    bots,
    activeBotId,
    botLibraryMap,
    sendFrame,
    installLibrarySkill,
    curateLibraryItem,
    confirmAction,
    showToast,
    refreshCatalog,
    libraryCatalogRequested,
    setLibraryCatalogRequested,
  } = useHespa();
  const [selectedBot, setSelectedBot] = useState(activeBotId || bots[0]?.id || "");
  const [createOpen, setCreateOpen] = useState(false);
  const [installOpen, setInstallOpen] = useState(false);
  const [catalogOpen, setCatalogOpen] = useState(libraryCatalogRequested);
  const [installUrl, setInstallUrl] = useState("");
  const [installSha, setInstallSha] = useState("");
  const [kind, setKind] = useState<LibraryItemKind>("skill");
  const [name, setName] = useState("");
  const [desc, setDesc] = useState("");
  const [content, setContent] = useState("");

  React.useEffect(() => {
    if (libraryCatalogRequested) {
      setCatalogOpen(true);
      setLibraryCatalogRequested(false);
    }
  }, [libraryCatalogRequested, setLibraryCatalogRequested]);

  const activeBot = selectedBot || bots[0]?.id || "";
  const assignedIds = activeBot ? botLibraryMap[activeBot] || [] : [];

  const sortedItems = useMemo(() => {
    return [...libraryItems].sort((a, b) => {
      const ma = libraryMeta[a.id];
      const mb = libraryMeta[b.id];
      const archivedDiff = Number(Boolean(ma?.archived)) - Number(Boolean(mb?.archived));
      if (archivedDiff !== 0) return archivedDiff;
      const pinnedDiff = Number(Boolean(mb?.pinned)) - Number(Boolean(ma?.pinned));
      if (pinnedDiff !== 0) return pinnedDiff;
      return a.name.localeCompare(b.name);
    });
  }, [libraryItems, libraryMeta]);

  const handleBotChange = (bid: string) => {
    setSelectedBot(bid);
    if (bid) sendFrame({ type: "list_bot_library", bot_id: bid });
  };

  const handleCreate = (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim() || !content.trim()) return;
    sendFrame({
      type: "create_library_item",
      spec: { kind, name: name.trim(), description: desc.trim(), content: content.trim() },
    });
    setName("");
    setDesc("");
    setContent("");
    setCreateOpen(false);
    showToast("Library item added", true);
  };

  const handleInstallSkill = (e: React.FormEvent) => {
    e.preventDefault();
    if (!installUrl.trim()) return;
    if (installLibrarySkill(installUrl.trim(), installSha.trim() || null)) {
      setInstallUrl("");
      setInstallSha("");
      setInstallOpen(false);
    }
  };

  const handleRefresh = () => {
    sendFrame({ type: "list_library" });
    sendFrame({ type: "list_library_meta" }, { silent: true });
    if (activeBot) sendFrame({ type: "list_bot_library", bot_id: activeBot }, { silent: true });
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3 sm:px-6">
        <div className="flex items-center gap-2">
          <span className="text-xs text-muted-foreground">Assign to bot:</span>
          <NativeSelect
            value={activeBot}
            onChange={(e) => handleBotChange(e.target.value)}
            className="h-7 w-40 text-xs"
          >
            {bots.map((b) => (
              <option key={b.id} value={b.id}>
                {b.name}
              </option>
            ))}
          </NativeSelect>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant={catalogOpen ? "secondary" : "outline"}
            size="sm"
            onClick={() => {
              if (!catalogOpen) refreshCatalog();
              setCatalogOpen((v) => !v);
            }}
          >
            <LayoutGrid className="h-3.5 w-3.5" />
            Catalog
          </Button>
          <Button variant="outline" size="sm" onClick={handleRefresh}>
            <RefreshCw className="h-3.5 w-3.5" />
            Refresh
          </Button>
          <Button
            variant={installOpen ? "secondary" : "outline"}
            size="sm"
            onClick={() => setInstallOpen((v) => !v)}
          >
            <Download className="h-3.5 w-3.5" />
            Install Skill
          </Button>
          <Button variant="default" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus className="h-3.5 w-3.5" />
            New Item
          </Button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6">
        <div className="mx-auto max-w-4xl space-y-3">
          {catalogOpen && <CatalogPanel onClose={() => setCatalogOpen(false)} />}
          {installOpen && (
            <form
              onSubmit={handleInstallSkill}
              className="rounded-xl border border-border bg-card p-4 space-y-3"
            >
              <div className="flex items-center justify-between gap-2">
                <div>
                  <div className="text-xs font-semibold text-foreground">
                    Install Portable Skill (agentskills.io / URL / Git)
                  </div>
                  <div className="text-[11px] text-muted-foreground">
                    Fetch a portable <code className="font-mono">SKILL.md</code> package with
                    optional commit SHA verification.
                  </div>
                </div>
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={() => setInstallOpen(false)}
                >
                  Close
                </Button>
              </div>
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-[minmax(0,1fr)_220px]">
                <div className="space-y-1">
                  <label className="text-[11px] font-medium text-muted-foreground">
                    Source URL / Git Repo
                  </label>
                  <Input
                    required
                    value={installUrl}
                    onChange={(e) => setInstallUrl(e.target.value)}
                    className="font-mono text-xs"
                    placeholder="https://github.com/org/skills/tree/main/my-skill"
                  />
                </div>
                <div className="space-y-1">
                  <label className="text-[11px] font-medium text-muted-foreground">
                    Pinned SHA (optional)
                  </label>
                  <Input
                    value={installSha}
                    onChange={(e) => setInstallSha(e.target.value)}
                    className="font-mono text-xs"
                    placeholder="commit sha"
                  />
                </div>
              </div>
              <div className="flex justify-end gap-2">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => setInstallOpen(false)}
                >
                  Cancel
                </Button>
                <Button type="submit" variant="default" size="sm" disabled={!installUrl.trim()}>
                  <Download className="h-3.5 w-3.5" />
                  Install Skill
                </Button>
              </div>
            </form>
          )}

          {sortedItems.length === 0 ? (
            <div className="py-16 text-center text-xs text-muted-foreground">
              No skills or MCP definitions in library yet.
            </div>
          ) : (
            sortedItems.map((item) => {
              const isAssigned = assignedIds.includes(item.id);
              const meta = libraryMeta[item.id];
              const isPinned = Boolean(meta?.pinned);
              const isArchived = Boolean(meta?.archived);
              const isEligible = meta ? meta.eligible : true;
              const missingReqs = meta?.missing_requirements || [];
              return (
                <div
                  key={item.id}
                  className={`flex flex-col gap-3 rounded-xl border border-border bg-card p-3.5 sm:flex-row sm:items-center sm:justify-between ${
                    isArchived ? "opacity-65" : ""
                  }`}
                >
                  <div className="min-w-0 space-y-1.5">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-sm font-semibold text-foreground">{item.name}</span>
                      <Badge variant={item.kind === "mcp" ? "info" : "secondary"}>
                        {item.kind}
                      </Badge>
                      {meta &&
                        (isEligible ? (
                          <Badge variant="success">
                            <CheckCircle2 className="h-3 w-3" />
                            Eligible
                          </Badge>
                        ) : (
                          <Badge
                            variant="warning"
                            title={`Missing requirements: ${missingReqs.join(", ")}`}
                          >
                            <AlertTriangle className="h-3 w-3" />
                            Missing: {missingReqs.join(", ") || "requirements"}
                          </Badge>
                        ))}
                      {isPinned && (
                        <Badge variant="default">
                          <Pin className="h-3 w-3" />
                          Pinned
                        </Badge>
                      )}
                      {isArchived && (
                        <Badge variant="outline">
                          <Archive className="h-3 w-3" />
                          Archived
                        </Badge>
                      )}
                    </div>
                    {item.description && (
                      <p className="text-xs text-muted-foreground">{item.description}</p>
                    )}
                    {meta && (
                      <div className="flex flex-wrap items-center gap-2.5 font-mono text-[11px] text-muted-foreground tabular-nums">
                        <span>
                          {meta.use_count} {meta.use_count === 1 ? "use" : "uses"}
                        </span>
                        {meta.pinned_sha && <span>sha:{meta.pinned_sha.slice(0, 7)}</span>}
                        {meta.source_url && (
                          <span className="max-w-[320px] truncate" title={meta.source_url}>
                            {meta.source_url}
                          </span>
                        )}
                      </div>
                    )}
                  </div>
                  <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    <Button
                      variant={isPinned ? "secondary" : "ghost"}
                      size="xs"
                      onClick={() => curateLibraryItem(item.id, { pinned: !isPinned })}
                      title={isPinned ? "Unpin item" : "Pin item"}
                    >
                      {isPinned ? (
                        <>
                          <PinOff className="h-3 w-3" />
                          Unpin
                        </>
                      ) : (
                        <>
                          <Pin className="h-3 w-3" />
                          Pin
                        </>
                      )}
                    </Button>
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => curateLibraryItem(item.id, { archived: !isArchived })}
                      title={isArchived ? "Restore archived item" : "Archive item"}
                    >
                      {isArchived ? (
                        <>
                          <ArchiveRestore className="h-3 w-3" />
                          Restore
                        </>
                      ) : (
                        <>
                          <Archive className="h-3 w-3" />
                          Archive
                        </>
                      )}
                    </Button>
                    {activeBot && (
                      <Button
                        variant={isAssigned ? "default" : "outline"}
                        size="xs"
                        onClick={() =>
                          sendFrame({
                            type: "assign_library_item",
                            bot_id: activeBot,
                            item_id: item.id,
                            assigned: !isAssigned,
                          })
                        }
                      >
                        {isAssigned ? "Assigned" : "Assign"}
                      </Button>
                    )}
                    <Button
                      variant="ghost"
                      size="icon"
                      className="hover:text-destructive"
                      onClick={() =>
                        confirmAction({
                          title: `Delete "${item.name}"`,
                          description: `Permanently delete ${item.kind} "${item.name}" from the shared library?`,
                          confirmLabel: "Delete Item",
                          destructive: true,
                          onConfirm: () =>
                            sendFrame({ type: "delete_library_item", item_id: item.id }),
                        })
                      }
                      aria-label="Delete library item"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>

      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>New Skill or MCP Definition</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleCreate} className="space-y-3">
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <label className="text-xs font-medium">Name</label>
                <Input required value={name} onChange={(e) => setName(e.target.value)} />
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium">Kind</label>
                <NativeSelect
                  value={kind}
                  onChange={(e) => setKind(e.target.value as LibraryItemKind)}
                >
                  <option value="skill">Skill (SKILL.md)</option>
                  <option value="mcp">MCP Server (JSON)</option>
                </NativeSelect>
              </div>
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">Description</label>
              <Input value={desc} onChange={(e) => setDesc(e.target.value)} />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium">Content</label>
              <Textarea
                required
                rows={6}
                value={content}
                onChange={(e) => setContent(e.target.value)}
                className="font-mono text-xs"
              />
            </div>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCreateOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="default">
                Save
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}

export function KnowledgeView() {
  const { knowledgeDocs, knowledgeHits, clearKnowledgeHits, sendFrame, showToast } = useHespa();
  const [query, setQuery] = useState("");
  const [docName, setDocName] = useState("");
  const [docContent, setDocContent] = useState("");
  const [pendingRead, setPendingRead] = useState<string | null>(null);
  const readOnly = docName.startsWith(KNOWLEDGE_VAULT_PREFIX);

  const selectDoc = (name: string, content: string) => {
    setDocName(name);
    const known = knowledgeDocs.find((d) => d.name === name);
    if (name.startsWith(KNOWLEDGE_VAULT_PREFIX) && (!known || known.truncated)) {
      setDocContent("");
      setPendingRead(name);
      sendFrame({ type: "read_knowledge", name });
      return;
    }
    setPendingRead(null);
    setDocContent(known?.content ?? content);
  };

  useEffect(() => {
    if (!pendingRead) return;
    const loaded = knowledgeDocs.find((d) => d.name === pendingRead && !d.truncated);
    if (loaded) {
      setDocContent(loaded.content);
      setPendingRead(null);
    }
  }, [knowledgeDocs, pendingRead]);

  const handleSave = (e: React.FormEvent) => {
    e.preventDefault();
    if (!docName.trim() || readOnly) return;
    sendFrame({ type: "save_knowledge", name: docName.trim(), content: docContent });
    showToast(`Saved ${docName.trim()}`, true);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3 sm:px-6">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (!query.trim()) {
              clearKnowledgeHits();
              sendFrame({ type: "list_knowledge" });
            } else {
              sendFrame({ type: "search_knowledge", query: query.trim() });
            }
          }}
          className="flex flex-1 max-w-md items-center gap-2"
        >
          <div className="relative flex-1">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-muted-foreground" />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search shared knowledge and vault…"
              className="pl-8"
            />
          </div>
          <Button type="submit" variant="secondary" size="sm">
            Search
          </Button>
        </form>
        <Button
          variant="outline"
          size="sm"
          onClick={() => {
            setDocName("notes.md");
            setDocContent("# Notes\n\n");
          }}
        >
          <Plus className="h-3.5 w-3.5" />
          New Doc
        </Button>
      </div>

      <div className="grid min-h-0 flex-1 grid-cols-1 md:grid-cols-[260px_minmax(0,1fr)]">
        <div className="overflow-y-auto border-b border-border p-3 md:border-b-0 md:border-r space-y-1">
          {knowledgeHits ? (
            knowledgeHits.map((h) => (
              <button
                key={h.name}
                type="button"
                onClick={() => {
                  const found = knowledgeDocs.find((d) => d.name === h.name);
                  selectDoc(h.name, found?.content || h.snippet);
                }}
                className="w-full rounded-lg border border-border bg-card p-2.5 text-left hover:bg-accent cursor-pointer space-y-1"
              >
                <div className="flex items-center gap-1.5 font-mono text-xs font-semibold text-foreground">
                  <span className="truncate">{h.name}</span>
                  {isVaultDoc(h) && <Badge variant="outline" className="shrink-0 text-[10px]">vault</Badge>}
                </div>
                <div className="line-clamp-2 text-[11px] text-muted-foreground">{h.snippet}</div>
              </button>
            ))
          ) : knowledgeDocs.length === 0 ? (
            <div className="py-8 text-center text-xs text-muted-foreground">No knowledge docs</div>
          ) : (
            knowledgeDocs.map((d) => (
              <button
                key={d.name}
                type="button"
                onClick={() => selectDoc(d.name, d.content)}
                className={`w-full rounded-md px-2.5 py-2 text-left text-xs transition-colors cursor-pointer ${
                  docName === d.name
                    ? "bg-accent text-accent-foreground font-medium"
                    : "text-muted-foreground hover:bg-accent/50 hover:text-foreground"
                }`}
              >
                <div className="truncate font-mono">{d.name}</div>
                <div className="text-[10px] opacity-70">
                  {formatDateTime(d.updated_at)}
                  {isVaultDoc(d) && " · vault · read-only"}
                </div>
              </button>
            ))
          )}
        </div>

        <form onSubmit={handleSave} className="flex min-h-0 flex-col gap-3 p-4 sm:p-5">
          <div className="flex items-center gap-2">
            <Input
              value={docName}
              onChange={(e) => setDocName(e.target.value)}
              placeholder="document.md"
              className="font-mono text-xs"
              readOnly={readOnly}
            />
            {readOnly ? (
              <Badge variant="outline" className="shrink-0 text-[11px]">
                Read-only vault note
              </Badge>
            ) : (
              <Button type="submit" variant="default" size="sm" disabled={!docName.trim()}>
                <Save className="h-3.5 w-3.5" />
                Save
              </Button>
            )}
          </div>
          <Textarea
            value={pendingRead ? "Loading note…" : docContent}
            onChange={(e) => setDocContent(e.target.value)}
            readOnly={readOnly}
            placeholder="Select a document or create a new shared Markdown note…"
            className="min-h-0 flex-1 resize-none font-mono text-xs leading-relaxed"
          />
        </form>
      </div>
    </div>
  );
}

export function AuditView() {
  const { auditEntries, bots, sendFrame } = useHespa();
  const [filter, setFilter] = useState("");

  const filtered = filter.trim()
    ? auditEntries.filter(
        (e) =>
          e.kind.toLowerCase().includes(filter.toLowerCase()) ||
          e.summary.toLowerCase().includes(filter.toLowerCase())
      )
    : auditEntries;

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex items-center justify-between gap-2 border-b border-border px-4 py-3 sm:px-6">
        <Input
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="Filter by event kind or summary…"
          className="max-w-xs"
        />
        <Button
          variant="outline"
          size="sm"
          onClick={() => sendFrame({ type: "list_audit", bot_id: null, kind: null, limit: 150 })}
        >
          <RefreshCw className="h-3.5 w-3.5" />
          Refresh
        </Button>
      </div>

      <div className="min-h-0 flex-1 overflow-auto px-4 py-4 sm:px-6">
        <div className="mx-auto max-w-5xl overflow-x-auto rounded-xl border border-border bg-card">
          <table className="w-full border-collapse text-left text-xs">
            <thead>
              <tr className="border-b border-border bg-muted/50 text-[11px] font-medium text-muted-foreground">
                <th className="px-3 py-2.5">Time</th>
                <th className="px-3 py-2.5">Kind</th>
                <th className="px-3 py-2.5">Bot</th>
                <th className="px-3 py-2.5">Summary</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border">
              {filtered.length === 0 ? (
                <tr>
                  <td colSpan={4} className="px-3 py-10 text-center text-muted-foreground">
                    No audit entries.
                  </td>
                </tr>
              ) : (
                filtered.map((entry) => {
                  const bot = entry.bot_id ? bots.find((b) => b.id === entry.bot_id)?.name : "—";
                  return (
                    <tr key={entry.id} className="hover:bg-accent/40">
                      <td className="whitespace-nowrap px-3 py-2 font-mono text-[11px] text-muted-foreground tabular-nums">
                        {formatDateTime(entry.ts)}
                      </td>
                      <td className="whitespace-nowrap px-3 py-2">
                        <Badge variant="outline">{entry.kind}</Badge>
                      </td>
                      <td className="whitespace-nowrap px-3 py-2 font-mono text-[11px] text-foreground">
                        {bot}
                      </td>
                      <td className="px-3 py-2 text-foreground">{entry.summary}</td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}

export function QuotaView() {
  const { quotaStats, sendFrame } = useHespa();

  const utilPct = quotaStats?.utilization_pct ?? null;
  const clampedUtil = utilPct != null ? Math.max(0, Math.min(100, utilPct)) : 0;
  const throttlePct = quotaStats ? Math.max(0, Math.min(100, quotaStats.throttle_pct)) : 80;
  const cachePct = quotaStats ? Math.max(0, Math.min(100, Math.round(quotaStats.cache_hit_ratio * 100))) : 0;

  const sortedCosts = quotaStats
    ? [...quotaStats.bot_costs].sort((a, b) => b.cost_usd - a.cost_usd || b.turns - a.turns)
    : [];
  const maxBotCost = Math.max(0.0001, ...sortedCosts.map((b) => b.cost_usd));
  const maxBotTokens = Math.max(
    1,
    ...sortedCosts.map((b) => b.input_tokens + b.output_tokens)
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex items-center justify-between border-b border-border px-4 py-3 sm:px-6">
        <span className="text-xs text-muted-foreground">Live spend, cache efficiency & rate-limit telemetry</span>
        <Button variant="outline" size="sm" onClick={() => sendFrame({ type: "get_quota_stats" })}>
          <RefreshCw className="h-3.5 w-3.5" />
          Refresh
        </Button>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-5 sm:px-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {!quotaStats ? (
            <div className="py-12 text-center text-xs text-muted-foreground">Loading quota stats…</div>
          ) : (
            <>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <div className="rounded-xl border border-border bg-card p-4 space-y-2">
                  <div className="text-xs text-muted-foreground">Total Spend</div>
                  <div className="font-mono text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                    ${quotaStats.total_cost_usd.toFixed(2)}
                  </div>
                  <div className="font-mono text-[11px] text-muted-foreground tabular-nums">
                    {sortedCosts.reduce((sum, b) => sum + b.turns, 0)} total turns across{" "}
                    {sortedCosts.length} bot{sortedCosts.length === 1 ? "" : "s"}
                  </div>
                </div>
                <div className="rounded-xl border border-border bg-card p-4 space-y-2">
                  <div className="flex items-center justify-between text-xs text-muted-foreground">
                    <span>Cache Hit Ratio</span>
                    <span className="font-mono text-[11px] tabular-nums">{cachePct}%</span>
                  </div>
                  <div className="font-mono text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                    {cachePct}%
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                    <div
                      className="h-full rounded-full bg-emerald-500 transition-all"
                      style={{ width: `${cachePct}%` }}
                    />
                  </div>
                </div>
                <div className="rounded-xl border border-border bg-card p-4 space-y-2">
                  <div className="flex items-center justify-between text-xs text-muted-foreground">
                    <span>Utilization / Throttle</span>
                    <span className="font-mono text-[11px] tabular-nums">
                      cap {Math.round(throttlePct)}%
                    </span>
                  </div>
                  <div className="font-mono text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                    {utilPct != null ? `${Math.round(utilPct)}%` : "—"}
                    <span className="ml-1.5 text-xs font-normal text-muted-foreground">
                      / {Math.round(throttlePct)}%
                    </span>
                  </div>
                  <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                    <div
                      className={`h-full rounded-full transition-all ${
                        clampedUtil >= 90
                          ? "bg-destructive"
                          : clampedUtil >= 75
                            ? "bg-amber-500"
                            : "bg-sky-500"
                      }`}
                      style={{ width: `${clampedUtil}%` }}
                    />
                    <div
                      title={`Throttle threshold: ${Math.round(throttlePct)}%`}
                      className="absolute bottom-0 top-0 w-0.5 bg-foreground/60"
                      style={{ left: `${throttlePct}%` }}
                    />
                  </div>
                </div>
              </div>

              {/* Per-Bot Spend & Token Sparkline Bars */}
              {sortedCosts.length > 0 && (
                <div className="rounded-xl border border-border bg-card p-4 space-y-3">
                  <div className="flex items-center justify-between">
                    <span className="text-xs font-semibold text-foreground">
                      Per-Bot Spend & Token Distribution
                    </span>
                    <span className="font-mono text-[11px] text-muted-foreground">
                      spend · tokens
                    </span>
                  </div>
                  <div className="space-y-2.5">
                    {sortedCosts.map((bc) => {
                      const totalToks = bc.input_tokens + bc.output_tokens;
                      const spendPct = Math.max(
                        bc.cost_usd > 0 ? 4 : 0,
                        Math.round((bc.cost_usd / maxBotCost) * 100)
                      );
                      const tokPct = Math.max(
                        totalToks > 0 ? 4 : 0,
                        Math.round((totalToks / maxBotTokens) * 100)
                      );
                      return (
                        <div key={bc.bot_id} className="space-y-1">
                          <div className="flex items-center justify-between gap-2 text-xs">
                            <span className="truncate font-medium text-foreground">
                              {bc.bot_name}
                            </span>
                            <span className="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
                              ${bc.cost_usd.toFixed(4)} · {formatTokens(totalToks)} tok · {bc.turns}t
                            </span>
                          </div>
                          <div className="grid grid-cols-2 gap-1.5">
                            <div className="h-1.5 overflow-hidden rounded-full bg-secondary" title="Relative spend">
                              <div
                                className="h-full rounded-full bg-primary/80"
                                style={{ width: `${spendPct}%` }}
                              />
                            </div>
                            <div className="h-1.5 overflow-hidden rounded-full bg-secondary" title="Relative tokens">
                              <div
                                className="h-full rounded-full bg-sky-500/80"
                                style={{ width: `${tokPct}%` }}
                              />
                            </div>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}

              <div className="overflow-x-auto rounded-xl border border-border bg-card">
                <table className="w-full border-collapse text-left text-xs">
                  <thead>
                    <tr className="border-b border-border bg-muted/50 text-[11px] font-medium text-muted-foreground">
                      <th className="px-3.5 py-2.5">Bot</th>
                      <th className="px-3.5 py-2.5 text-right">Turns</th>
                      <th className="px-3.5 py-2.5 text-right">Tokens (in → out)</th>
                      <th className="px-3.5 py-2.5 text-right">Cache Read</th>
                      <th className="px-3.5 py-2.5 text-right">Spend</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border">
                    {sortedCosts.length === 0 ? (
                      <tr>
                        <td colSpan={5} className="px-3.5 py-10 text-center text-muted-foreground">
                          No turn usage recorded yet.
                        </td>
                      </tr>
                    ) : (
                      sortedCosts.map((bc) => (
                        <tr key={bc.bot_id} className="hover:bg-accent/40">
                          <td className="px-3.5 py-2.5 font-medium text-foreground">
                            {bc.bot_name}
                          </td>
                          <td className="px-3.5 py-2.5 text-right font-mono tabular-nums">
                            {bc.turns}
                          </td>
                          <td className="px-3.5 py-2.5 text-right font-mono text-muted-foreground tabular-nums">
                            {formatTokens(bc.input_tokens)} → {formatTokens(bc.output_tokens)}
                          </td>
                          <td className="px-3.5 py-2.5 text-right font-mono text-muted-foreground tabular-nums">
                            {formatTokens(bc.cache_read_tokens)}
                          </td>
                          <td className="px-3.5 py-2.5 text-right font-mono font-medium text-foreground tabular-nums">
                            ${bc.cost_usd.toFixed(4)}
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
