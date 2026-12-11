import React, { useEffect, useMemo, useState } from "react";
import {
  ArrowLeft,
  AlertTriangle,
  Archive,
  ArchiveRestore,
  BookOpen,
  CheckCircle2,
  Download,
  Layers,
  LayoutGrid,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Save,
  Search,
  ShieldCheck,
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
import { EmptyState, LoadingState } from "@/components/ui/states";
import { engineDisplayName, formatDateTime, formatTokens } from "@/lib/format";
import { engineQuotas, maxUsedPct } from "@/lib/quota";
import { EngineQuotaCard } from "@/components/views/EngineQuotas";
import { useHespa } from "@/lib/store";
import {
  isVaultDoc,
  KNOWLEDGE_VAULT_PREFIX,
  knowledgeDocLabel,
  knowledgeDocSlug,
} from "@/lib/knowledge";
import { cn } from "@/lib/utils";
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
    loadedLists,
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
      <div className="flex flex-wrap items-center justify-between gap-2 min-h-12 border-b border-border px-4 py-2 sm:px-6">
        <div className="flex items-center gap-2">
          <label htmlFor="library-assign-bot" className="text-xs text-muted-foreground">
            Assign to bot:
          </label>
          <NativeSelect
            id="library-assign-bot"
            value={activeBot}
            onChange={(e) => handleBotChange(e.target.value)}
            className="h-9 w-40 sm:h-7 sm:text-xs"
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
                  <div className="text-2xs text-muted-foreground">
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
                  <label className="text-2xs font-medium text-muted-foreground">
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
                  <label className="text-2xs font-medium text-muted-foreground">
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

          {!loadedLists.has("library") ? (
            <LoadingState label="Loading library…" />
          ) : sortedItems.length === 0 ? (
            <EmptyState
              icon={Layers}
              title="Library is empty"
              hint="Skills, MCP servers and prompts live here once and can be assigned to any bot. Browse the catalog or install a skill from a Git URL."
              action={
                catalogOpen ? undefined : (
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    refreshCatalog();
                    setCatalogOpen(true);
                  }}
                >
                  <LayoutGrid className="h-3.5 w-3.5" />
                  Browse Catalog
                </Button>
                )
              }
            />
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
                      <div className="flex flex-wrap items-center gap-2.5 text-2xs text-muted-foreground tabular-nums">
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
  const {
    knowledgeDocs,
    knowledgeHits,
    clearKnowledgeHits,
    sendFrame,
    showToast,
    loadedLists,
    saveKnowledge,
    deleteKnowledge,
    confirmAction,
  } = useHespa();
  const [query, setQuery] = useState("");
  const [docName, setDocName] = useState("");
  const [docContent, setDocContent] = useState("");
  const [pendingRead, setPendingRead] = useState<string | null>(null);
  // Slug of the shared doc the editor opened (`null` for a new doc): saving it again
  // replaces it without asking; saving under another existing name asks first.
  const [openedSlug, setOpenedSlug] = useState<string | null>(null);
  const readOnly = docName.startsWith(KNOWLEDGE_VAULT_PREFIX);
  // A document is open (selected or new). Phones show either the list or the editor.
  const editing = docName !== "" || docContent !== "" || pendingRead !== null;
  const closeDoc = () => {
    setDocName("");
    setDocContent("");
    setPendingRead(null);
    setOpenedSlug(null);
  };
  const newDoc = () => {
    setPendingRead(null);
    setOpenedSlug(null);
    setDocName("notes.md");
    setDocContent("# Notes\n\n");
  };

  const selectDoc = (name: string, content: string) => {
    setDocName(name);
    setOpenedSlug(name.startsWith(KNOWLEDGE_VAULT_PREFIX) ? null : knowledgeDocSlug(name));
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
    const slug = knowledgeDocSlug(docName);
    if (!slug) {
      showToast(`"${docName.trim()}" is not a valid document name`, false);
      return;
    }
    const exists = knowledgeDocs.some((d) => !isVaultDoc(d) && knowledgeDocSlug(d.name) === slug);
    const save = () => {
      saveKnowledge(docName, docContent, exists);
      setOpenedSlug(slug);
    };
    if (exists && openedSlug !== slug) {
      confirmAction({
        title: `Replace ${slug}?`,
        description: "A shared doc with this name exists. Saving replaces its content.",
        confirmLabel: "Replace",
        destructive: true,
        onConfirm: save,
      });
      return;
    }
    save();
  };

  const handleDelete = () => {
    const slug = openedSlug;
    if (!slug) return;
    confirmAction({
      title: `Delete ${slug}?`,
      description: "The shared doc is removed for every bot. This cannot be undone.",
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => {
        deleteKnowledge(slug);
        closeDoc();
      },
    });
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex flex-wrap items-center justify-between gap-2 min-h-12 border-b border-border px-4 py-2 sm:px-6">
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
              aria-label="Search knowledge docs"
              className="pl-8"
            />
          </div>
          <Button type="submit" variant="secondary" size="sm">
            Search
          </Button>
        </form>
        <Button variant="outline" size="sm" onClick={newDoc}>
          <Plus className="h-3.5 w-3.5" />
          New Doc
        </Button>
      </div>

      <div className="grid min-h-0 flex-1 grid-cols-1 md:grid-cols-[260px_minmax(0,1fr)]">
        <div
          className={cn(
            "space-y-1 overflow-y-auto p-3 md:block md:border-r md:border-border",
            editing && "hidden"
          )}
        >
          {knowledgeHits && knowledgeHits.length === 0 ? (
            <EmptyState compact icon={Search} title="No matching docs" />
          ) : knowledgeHits ? (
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
                  <span className="truncate" title={h.name}>
                    {knowledgeDocLabel(h.name)}
                  </span>
                  {isVaultDoc(h) && <Badge variant="outline" className="shrink-0 text-2xs">vault</Badge>}
                </div>
                <div className="line-clamp-2 text-2xs text-muted-foreground">{h.snippet}</div>
              </button>
            ))
          ) : !loadedLists.has("knowledge") ? (
            <LoadingState compact label="Loading docs…" />
          ) : knowledgeDocs.length === 0 ? (
            <EmptyState
              compact
              icon={BookOpen}
              title="No knowledge docs yet"
              hint="Shared Markdown notes every bot can read and search over MCP."
            />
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
                <div className="truncate font-mono" title={d.name}>
                  {knowledgeDocLabel(d.name)}
                </div>
                <div className="text-2xs opacity-70">
                  {formatDateTime(d.updated_at)}
                  {isVaultDoc(d) && " · vault · read-only"}
                </div>
              </button>
            ))
          )}
        </div>

        {!editing ? (
          <div className="hidden min-h-0 items-center justify-center md:flex">
            <EmptyState
              icon={BookOpen}
              title="No document open"
              hint="Pick a doc on the left or start a new shared note. Vault notes open read-only."
              action={
                <Button variant="outline" size="sm" onClick={newDoc}>
                  <Plus className="h-3.5 w-3.5" />
                  New Doc
                </Button>
              }
            />
          </div>
        ) : (
          <form onSubmit={handleSave} className="flex min-h-0 flex-col gap-3 p-4 sm:p-5">
            <div className="flex items-center gap-2">
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="md:hidden"
                onClick={closeDoc}
                aria-label="Back to docs"
              >
                <ArrowLeft className="h-3.5 w-3.5" />
              </Button>
              {readOnly ? (
                <div className="min-w-0 flex-1 truncate font-mono text-xs text-foreground" title={docName}>
                  {knowledgeDocLabel(docName)}
                </div>
              ) : (
                <Input
                  value={docName}
                  onChange={(e) => setDocName(e.target.value)}
                  placeholder="document.md"
                  aria-label="Document name"
                  className="font-mono text-xs"
                />
              )}
              {readOnly ? (
                <Badge variant="outline" className="shrink-0 text-2xs">
                  <span className="hidden sm:inline">Read-only vault note</span>
                  <span className="sm:hidden">Read-only</span>
                </Badge>
              ) : (
                <>
                  {openedSlug && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={handleDelete}
                      aria-label={`Delete ${openedSlug}`}
                      title="Delete this doc"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </Button>
                  )}
                  <Button type="submit" variant="default" size="sm" disabled={!docName.trim()}>
                    <Save className="h-3.5 w-3.5" />
                    Save
                  </Button>
                </>
              )}
            </div>
            <Textarea
              value={pendingRead ? "Loading note…" : docContent}
              onChange={(e) => setDocContent(e.target.value)}
              readOnly={readOnly}
              placeholder="Select a document or create a new shared Markdown note…"
              aria-label="Document content"
              className="min-h-0 flex-1 resize-none font-mono text-xs leading-relaxed"
            />
          </form>
        )}
      </div>
    </div>
  );
}

export function AuditView() {
  const { auditEntries, bots, sendFrame, loadedLists } = useHespa();
  const [filter, setFilter] = useState("");

  const needle = filter.trim().toLowerCase();
  const filtered = needle
    ? auditEntries.filter(
        (e) => e.kind.toLowerCase().includes(needle) || e.summary.toLowerCase().includes(needle)
      )
    : auditEntries;
  const botName = (id: string | null | undefined) =>
    id ? (bots.find((b) => b.id === id)?.name ?? id) : "—";

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <div className="flex items-center justify-between gap-2 min-h-12 border-b border-border px-4 py-2 sm:px-6">
        <Input
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="Filter by event kind or summary…"
          aria-label="Filter audit entries"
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
        <div className="mx-auto max-w-5xl">
          {!loadedLists.has("audit") ? (
            <LoadingState label="Loading audit trail…" />
          ) : filtered.length === 0 ? (
            <EmptyState
              icon={ShieldCheck}
              title={needle ? "No matching audit entries" : "No audit entries yet"}
              hint={
                needle
                  ? "Nothing matches that kind or summary."
                  : "Permission decisions, tool calls and Kanban dispatches are recorded here as they happen."
              }
            />
          ) : (
            <>
              {/* Narrow screens: one stacked card per entry instead of a squeezed table. */}
              <ul className="divide-y divide-border overflow-hidden rounded-xl border border-border bg-card sm:hidden">
                {filtered.map((entry) => (
                  <li key={entry.id} className="space-y-1.5 px-3 py-2.5 text-xs">
                    <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                      <Badge variant="outline">{entry.kind}</Badge>
                      <span className="font-mono text-2xs text-foreground">{botName(entry.bot_id)}</span>
                      <span className="ml-auto text-2xs text-muted-foreground tabular-nums">
                        {formatDateTime(entry.ts)}
                      </span>
                    </div>
                    <p className="break-words text-foreground">
                      <InlineCode text={entry.summary} />
                    </p>
                  </li>
                ))}
              </ul>
              <div className="hidden overflow-x-auto rounded-xl border border-border bg-card sm:block">
                <table className="w-full border-collapse text-left text-xs">
                  <thead>
                    <tr className="border-b border-border text-2xs font-medium text-muted-foreground">
                      <th scope="col" className="px-3 py-2.5">Time</th>
                      <th scope="col" className="px-3 py-2.5">Kind</th>
                      <th scope="col" className="px-3 py-2.5">Bot</th>
                      <th scope="col" className="px-3 py-2.5">Summary</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border">
                    {filtered.map((entry) => (
                      <tr key={entry.id} className="hover:bg-accent/40">
                        <td className="whitespace-nowrap px-3 py-2 text-2xs text-muted-foreground tabular-nums">
                          {formatDateTime(entry.ts)}
                        </td>
                        <td className="whitespace-nowrap px-3 py-2">
                          <Badge variant="outline">{entry.kind}</Badge>
                        </td>
                        <td className="whitespace-nowrap px-3 py-2 font-mono text-2xs text-foreground">
                          {botName(entry.bot_id)}
                        </td>
                        <td className="break-words px-3 py-2 text-foreground">
                          <InlineCode text={entry.summary} />
                        </td>
                      </tr>
                    ))}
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

/** Renders `backtick` spans of a plain-text summary as inline code (no other markup). */
function InlineCode({ text }: { text: string }) {
  const parts = text.split("`");
  // An odd number of backticks leaves the last span unterminated: show it verbatim.
  if (parts.length % 2 === 0) return <>{text}</>;
  return (
    <>
      {parts.map((part, i) =>
        i % 2 === 1 ? (
          <code key={i} className="rounded bg-muted px-1 py-px font-mono text-2xs">
            {part}
          </code>
        ) : (
          <React.Fragment key={i}>{part}</React.Fragment>
        )
      )}
    </>
  );
}

export function QuotaView() {
  const { quotaStats, sendFrame } = useHespa();
  const [refreshing, setRefreshing] = useState(false);
  // A new report (the refresh answer) ends the refresh.
  useEffect(() => setRefreshing(false), [quotaStats]);
  const engines = engineQuotas(quotaStats);
  // eslint-disable-next-line react-hooks/purity -- reset countdowns are relative to this render
  const nowSecs = Math.floor(Date.now() / 1000);
  const canRefresh = engines.some((e) => e.can_refresh);
  const highest = engines.reduce<{ name: string; pct: number } | null>((acc, e) => {
    const pct = maxUsedPct(e);
    if (pct == null || (acc && acc.pct >= pct)) return acc;
    return { name: engineDisplayName(e.engine), pct };
  }, null);

  const utilPct = highest?.pct ?? quotaStats?.utilization_pct ?? null;
  const clampedUtil = utilPct != null ? Math.max(0, Math.min(100, utilPct)) : 0;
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
      <div className="flex items-center justify-between min-h-12 border-b border-border px-4 py-2 sm:px-6">
        <span className="text-xs text-muted-foreground">Engine usage limits, spend & cache efficiency</span>
        <Button
          variant="outline"
          size="sm"
          disabled={refreshing}
          title={canRefresh ? "Fetch fresh limits from engines that offer a read call" : "Reload"}
          onClick={() => {
            setRefreshing(true);
            sendFrame({ type: "refresh_engine_quotas" });
          }}
        >
          <RefreshCw className={cn("h-3.5 w-3.5", refreshing && "animate-spin")} />
          {refreshing ? "Refreshing…" : "Refresh"}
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
                  <div className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                    ${quotaStats.total_cost_usd.toFixed(2)}
                  </div>
                  <div className="text-2xs text-muted-foreground tabular-nums">
                    {sortedCosts.reduce((sum, b) => sum + b.turns, 0)} total turns across{" "}
                    {sortedCosts.length} bot{sortedCosts.length === 1 ? "" : "s"}
                  </div>
                </div>
                <div className="rounded-xl border border-border bg-card p-4 space-y-2">
                  <div className="text-xs text-muted-foreground">Cache Hit Ratio</div>
                  <div className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                    {cachePct}%
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                    <div
                      className="h-full rounded-full bg-success transition-all"
                      style={{ width: `${cachePct}%` }}
                    />
                  </div>
                </div>
                <div className="rounded-xl border border-border bg-card p-4 space-y-2">
                  <div className="flex items-center justify-between text-xs text-muted-foreground">
                    <span className="truncate" title={highest ? `Highest current window: ${highest.name}` : undefined}>
                      {highest ? `Highest: ${highest.name}` : "Highest engine usage"}
                    </span>
                  </div>
                  <div className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                    {utilPct != null ? `${Math.round(utilPct)}%` : "—"}
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                    <div
                      className={`h-full rounded-full transition-all ${
                        clampedUtil >= 90
                          ? "bg-destructive"
                          : clampedUtil >= 75
                            ? "bg-warning"
                            : "bg-signal"
                      }`}
                      style={{ width: `${clampedUtil}%` }}
                    />
                  </div>
                </div>
              </div>

              {engines.length > 0 && (
                <section className="space-y-2" aria-label="Engine limits">
                  <div className="flex items-center justify-between">
                    <span className="text-xs font-semibold text-foreground">Engine limits</span>
                    <span className="text-2xs text-muted-foreground tabular-nums">
                      reset times in local time
                    </span>
                  </div>
                  <div className="grid grid-cols-1 gap-3 md:grid-cols-2 md:items-start">
                    {engines.map((q) => (
                      <EngineQuotaCard key={q.engine} quota={q} now={nowSecs} />
                    ))}
                  </div>
                </section>
              )}

              {/* Per-Bot Spend & Token Sparkline Bars */}
              {sortedCosts.length > 0 && (
                <div className="rounded-xl border border-border bg-card p-4 space-y-3">
                  <div className="flex items-center justify-between">
                    <span className="text-xs font-semibold text-foreground">
                      Per-Bot Spend & Token Distribution
                    </span>
                    <span className="font-mono text-2xs text-muted-foreground">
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
                            <span className="shrink-0 text-2xs text-muted-foreground tabular-nums">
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
                                className="h-full rounded-full bg-signal-soft"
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
                    <tr className="border-b border-border whitespace-nowrap text-2xs font-medium text-muted-foreground">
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
                          <td className="px-3.5 py-2.5 text-right tabular-nums">
                            {bc.turns}
                          </td>
                          <td className="px-3.5 py-2.5 text-right text-muted-foreground tabular-nums">
                            {formatTokens(bc.input_tokens)} → {formatTokens(bc.output_tokens)}
                          </td>
                          <td className="px-3.5 py-2.5 text-right text-muted-foreground tabular-nums">
                            {formatTokens(bc.cache_read_tokens)}
                          </td>
                          <td className="px-3.5 py-2.5 text-right font-medium text-foreground tabular-nums">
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
