import { useMemo, useRef, useState } from "react";
import {
  BookMarked,
  BookOpen,
  Code2,
  FileText,
  Film,
  Globe,
  Headphones,
  Image as ImageIcon,
  Layers,
  Loader2,
  MessageSquare,
  Plus,
  RefreshCw,
  Search,
  Send,
  Sparkles,
  Upload,
  X,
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
import { Input, Textarea } from "@/components/ui/input";
import { buildAuthHeaders, handleMarkdownCopyClick } from "@/lib/format";
import { renderMarkdown } from "@/lib/markdown";
import { useHespa } from "@/lib/store";
import type { PlaybookSourceKind } from "@/lib/types";
import { cn } from "@/lib/utils";

type PlaybookTab = "handbook" | "guides" | "observations" | "search" | "ingest";

function SourceKindBadge({ kind }: { kind: PlaybookSourceKind }) {
  switch (kind) {
    case "video":
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <Film className="h-3 w-3 text-sky-400" />
          video
        </Badge>
      );
    case "audio":
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <Headphones className="h-3 w-3 text-violet-400" />
          audio
        </Badge>
      );
    case "document":
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <FileText className="h-3 w-3 text-amber-400" />
          doc
        </Badge>
      );
    case "image":
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <ImageIcon className="h-3 w-3 text-emerald-400" />
          image
        </Badge>
      );
    case "codebase":
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <Code2 className="h-3 w-3 text-cyan-400" />
          code
        </Badge>
      );
    case "session":
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <MessageSquare className="h-3 w-3 text-emerald-400" />
          session
        </Badge>
      );
    case "text_file":
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <FileText className="h-3 w-3 text-muted-foreground" />
          text
        </Badge>
      );
    default:
      return (
        <Badge variant="outline" className="gap-1 font-mono text-[11px]">
          <Globe className="h-3 w-3 text-muted-foreground" />
          web
        </Badge>
      );
  }
}

export function PlaybooksView() {
  const {
    playbooks,
    playbookCapabilities,
    activePlaybook,
    selectPlaybook,
    playbookDetail,
    playbookDoc,
    clearPlaybookDoc,
    playbookSearchHits,
    clearPlaybookSearch,
    playbookProgress,
    dismissPlaybookProgress,
    playbookConsult,
    playbookConsultLoading,
    runPlaybookConsult,
    bots,
    sessionsByBot,
    sendFrame,
    showToast,
  } = useHespa();

  const [tab, setTab] = useState<PlaybookTab>("handbook");
  const [newOpen, setNewOpen] = useState(false);
  const [newName, setNewName] = useState("");

  // Observations filter
  const [obsFilter, setObsFilter] = useState("");
  const [kindFilter, setKindFilter] = useState<string>("all");

  // Guide topic synth
  const [topicInput, setTopicInput] = useState("");

  // Search & Consult
  const [searchQuery, setSearchQuery] = useState("");
  const [searchContext, setSearchContext] = useState(true);
  const [consultQuestion, setConsultQuestion] = useState("");

  // Ingest & Queue
  const [ingestTarget, setIngestTarget] = useState("");
  const [ingestBotId, setIngestBotId] = useState("");
  const [ingestLang, setIngestLang] = useState("en");
  const [ingestTextOnly, setIngestTextOnly] = useState(false);
  const [uploading, setUploading] = useState(false);
  const [selectedSessionDistill, setSelectedSessionDistill] = useState("");
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  // Quick Contribute
  const [contribTitle, setContribTitle] = useState("");
  const [contribBody, setContribBody] = useState("");
  const [contribTags, setContribTags] = useState("");
  const [contribStack, setContribStack] = useState("");

  const allSessions = useMemo(() => {
    const out: { id: string; label: string }[] = [];
    for (const b of bots) {
      for (const s of sessionsByBot[b.id] || []) {
        out.push({
          id: s.id,
          label: `${b.name} / ${s.title || (s.kind === "main" ? "Main" : "Thread")}`,
        });
      }
    }
    return out;
  }, [bots, sessionsByBot]);

  const filteredObs = useMemo(() => {
    const list = playbookDetail?.observations || [];
    const q = obsFilter.trim().toLowerCase();
    return list.filter((o) => {
      if (kindFilter !== "all" && o.source_kind !== kindFilter) return false;
      if (!q) return true;
      return (
        o.title.toLowerCase().includes(q) ||
        o.creator.toLowerCase().includes(q) ||
        o.tags.some((t) => t.toLowerCase().includes(q)) ||
        o.stack.some((s) => s.toLowerCase().includes(q))
      );
    });
  }, [playbookDetail, obsFilter, kindFilter]);

  const pendingQueue = useMemo(() => {
    return (playbookDetail?.queue_lines || [])
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith("#"));
  }, [playbookDetail]);

  const createPlaybook = () => {
    const clean = newName.trim();
    if (!clean) return;
    sendFrame({ type: "init_playbook", name: clean });
    setNewName("");
    setNewOpen(false);
    showToast(`Initialized playbook ${clean}`, true);
  };

  const openDoc = (relPath: string) => {
    if (!activePlaybook) return;
    sendFrame({ type: "read_playbook_doc", playbook: activePlaybook, rel_path: relPath });
  };

  const runSearch = () => {
    if (!activePlaybook || !searchQuery.trim()) return;
    sendFrame({
      type: "search_playbook",
      playbook: activePlaybook,
      query: searchQuery.trim(),
      limit: 12,
      context: searchContext,
    });
  };

  const runConsult = () => {
    if (!activePlaybook || !consultQuestion.trim() || playbookConsultLoading) return;
    runPlaybookConsult({
      playbook: activePlaybook,
      question: consultQuestion.trim(),
      botId: ingestBotId || null,
      lang: ingestLang,
    });
  };

  const triggerIngest = (targetOverride?: string) => {
    const tgt = (targetOverride ?? ingestTarget).trim();
    if (!activePlaybook || !tgt) return;
    sendFrame({
      type: "ingest_playbook_source",
      playbook: activePlaybook,
      target: tgt,
      bot_id: ingestBotId || null,
      lang: ingestLang,
      vision: ingestTextOnly ? false : null,
      text_only: ingestTextOnly,
      max_frames: null,
    });
    if (!targetOverride) setIngestTarget("");
    showToast(`Started ingesting into ${activePlaybook}`, true);
  };

  const addToQueue = () => {
    const tgt = ingestTarget.trim();
    if (!activePlaybook || !tgt) return;
    const targets = tgt
      .split("\n")
      .map((l) => l.trim())
      .filter(Boolean);
    if (targets.length === 0) return;
    sendFrame({
      type: "add_playbook_queue",
      playbook: activePlaybook,
      targets,
    });
    setIngestTarget("");
    showToast(`Queued ${targets.length} item(s)`, true);
  };

  const handleFileUpload = async (files: FileList | null) => {
    if (!files || files.length === 0 || !activePlaybook) return;
    setUploading(true);
    try {
      for (const file of Array.from(files)) {
        const res = await fetch("/upload", {
          method: "POST",
          credentials: "same-origin",
          headers: buildAuthHeaders({
            "Content-Type": file.type || "application/octet-stream",
            "X-Filename": encodeURIComponent(file.name),
          }),
          body: file,
        });
        if (!res.ok) {
          showToast(`Upload failed for ${file.name} (${res.status})`, false);
          continue;
        }
        const uploaded = (await res.json()) as { path?: string };
        if (uploaded.path) {
          triggerIngest(uploaded.path);
        }
      }
    } catch {
      showToast("Failed uploading file for Playbook ingest", false);
    } finally {
      setUploading(false);
      if (fileInputRef.current) fileInputRef.current.value = "";
    }
  };

  const submitContribution = () => {
    if (!activePlaybook || !contribTitle.trim() || !contribBody.trim()) return;
    sendFrame({
      type: "contribute_playbook",
      playbook: activePlaybook,
      title: contribTitle.trim(),
      body: contribBody.trim(),
      tags: contribTags
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean),
      stack: contribStack
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean),
      skill_level: "intermediate",
    });
    setContribTitle("");
    setContribBody("");
    setContribTags("");
    setContribStack("");
    showToast(`Saved observation into ${activePlaybook}`, true);
  };

  const triggerSynthesize = (topic?: string) => {
    if (!activePlaybook) return;
    sendFrame({
      type: "synthesize_playbook",
      playbook: activePlaybook,
      topic: topic || null,
      bot_id: ingestBotId || null,
      lang: ingestLang,
      min_guide_sources: 2,
    });
    showToast(
      topic ? `Synthesizing guide "${topic}"…` : `Synthesizing PLAYBOOK.md & guides…`,
      true
    );
  };

  const docHtml = useMemo(
    () => (playbookDoc ? renderMarkdown(playbookDoc.content) : ""),
    [playbookDoc]
  );
  const handbookHtml = useMemo(
    () => renderMarkdown(playbookDetail?.handbook_md || "*Loading handbook…*"),
    [playbookDetail?.handbook_md]
  );
  const consultHtml = useMemo(
    () => (playbookConsult ? renderMarkdown(playbookConsult.answer) : ""),
    [playbookConsult]
  );

  const activeProgress =
    playbookProgress &&
    playbookProgress.stage !== "done" &&
    (!activePlaybook || playbookProgress.playbook === activePlaybook)
      ? playbookProgress
      : null;

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {/* Header Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border px-5 py-3">
        <div className="flex flex-wrap items-center gap-2.5">
          <BookMarked className="h-4 w-4 text-muted-foreground" />
          <select
            aria-label="Active Playbook"
            value={activePlaybook || ""}
            onChange={(e) => selectPlaybook(e.target.value)}
            className="h-8 rounded-md border border-border bg-secondary px-2.5 text-xs font-medium text-foreground focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            {playbooks.length === 0 && <option value="">No playbooks yet</option>}
            {playbooks.map((p) => (
              <option key={p.slug} value={p.slug}>
                {p.slug} ({p.observation_count} obs · {p.guide_count} guides)
              </option>
            ))}
          </select>

          <Button size="sm" variant="outline" onClick={() => setNewOpen(true)} className="h-8 text-xs">
            <Plus className="h-3.5 w-3.5" />
            New Playbook
          </Button>

          {activePlaybook && (
            <Button
              size="sm"
              variant="secondary"
              onClick={() => triggerSynthesize()}
              className="h-8 text-xs"
            >
              <Sparkles className="h-3.5 w-3.5" />
              Synthesize
            </Button>
          )}

          <Button
            size="sm"
            variant="ghost"
            onClick={() => sendFrame({ type: "list_playbooks" })}
            aria-label="Refresh playbooks"
            className="h-8 w-8 p-0"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </Button>
        </div>

        {/* Capability summary pills */}
        {playbookCapabilities && (
          <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
            <Badge variant="outline" className="font-mono text-[11px]">
              {playbookCapabilities.llm_configured
                ? `LLM: ${playbookCapabilities.llm_model}${playbookCapabilities.llm_vision ? " · Vision" : ""}`
                : "Backend: Hespa Bot"}
            </Badge>
            {playbookCapabilities.yt_dlp && (
              <Badge variant="outline" className="font-mono text-[11px]">
                yt-dlp
              </Badge>
            )}
            {playbookCapabilities.ffmpeg && (
              <Badge variant="outline" className="font-mono text-[11px]">
                ffmpeg
              </Badge>
            )}
            {playbookCapabilities.whisper_cli && (
              <Badge variant="outline" className="font-mono text-[11px]">
                voice
              </Badge>
            )}
            {playbookCapabilities.pdftotext && (
              <Badge variant="outline" className="font-mono text-[11px]">
                pdf
              </Badge>
            )}
          </div>
        )}
      </div>

      {/* Live Ingest / Synthesis Progress Strip (scoped to active playbook) */}
      {activeProgress && (
        <div
          className={cn(
            "flex items-center justify-between gap-3 border-b border-border px-5 py-2 text-xs",
            activeProgress.stage === "error"
              ? "bg-destructive/10 text-destructive"
              : "bg-secondary/60 text-foreground"
          )}
        >
          <span className="flex min-w-0 items-center gap-2 truncate">
            {activeProgress.stage !== "error" && (
              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-sky-400" />
            )}
            <span className="font-mono uppercase text-[11px] text-muted-foreground">
              {activeProgress.stage}
            </span>
            {activeProgress.chapter_total > 0 && (
              <span className="font-mono text-[11px] tabular-nums">
                {activeProgress.chapter_current}/{activeProgress.chapter_total}
              </span>
            )}
            <span className="truncate">{activeProgress.message}</span>
          </span>
          <button
            type="button"
            onClick={dismissPlaybookProgress}
            aria-label="Dismiss progress"
            className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* Sub-Tabs */}
      <div className="flex items-center gap-1 overflow-x-auto border-b border-border px-5 py-2">
        {(
          [
            ["handbook", "Handbook", BookOpen],
            ["guides", `Guides (${playbookDetail?.guides.length ?? 0})`, Layers],
            ["observations", `Observations (${playbookDetail?.observations.length ?? 0})`, FileText],
            ["search", "Search & Consult", Search],
            ["ingest", `Ingest & Queue (${pendingQueue.length})`, Upload],
          ] as const
        ).map(([id, label, Icon]) => (
          <button
            key={id}
            type="button"
            onClick={() => {
              setTab(id);
              clearPlaybookDoc();
            }}
            className={cn(
              "flex shrink-0 items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors cursor-pointer",
              tab === id
                ? "bg-accent text-accent-foreground"
                : "text-muted-foreground hover:bg-accent/50 hover:text-foreground"
            )}
          >
            <Icon className="h-3.5 w-3.5" />
            {label}
          </button>
        ))}
      </div>

      {/* Main View Body */}
      <div className="min-h-0 flex-1 overflow-y-auto px-5 py-5">
        {!activePlaybook ? (
          <div className="mx-auto max-w-lg rounded-xl border border-border bg-card p-8 text-center">
            <BookMarked className="mx-auto mb-3 h-7 w-7 text-muted-foreground" />
            <h2 className="text-sm font-semibold text-foreground">No AI Playbooks yet</h2>
            <p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">
              Create domain-specific craftsmanship handbooks from web articles, docs, PDFs,
              DOCX/EPUB books, podcasts, videos, diagrams, local codebases, or solved Hespa
              sessions — indexed per chapter with SQLite FTS5 for instant agent MCP recall.
            </p>
            <Button size="sm" className="mt-4" onClick={() => setNewOpen(true)}>
              <Plus className="h-3.5 w-3.5" />
              Create First Playbook
            </Button>
          </div>
        ) : playbookDoc ? (
          /* Document Reader Overlay */
          <div className="mx-auto max-w-4xl space-y-4">
            <div className="flex items-center justify-between gap-2 border-b border-border pb-3">
              <div>
                <div className="font-mono text-xs text-muted-foreground">
                  {playbookDoc.playbook} / {playbookDoc.rel_path}
                </div>
              </div>
              <Button size="sm" variant="outline" onClick={clearPlaybookDoc} className="h-7 text-xs">
                <X className="h-3.5 w-3.5" />
                Back
              </Button>
            </div>
            <div
              onClick={handleMarkdownCopyClick}
              className="hespa-md text-sm leading-relaxed"
              dangerouslySetInnerHTML={{ __html: docHtml }}
            />
          </div>
        ) : tab === "handbook" ? (
          <div className="mx-auto max-w-4xl space-y-4">
            {playbookDetail?.summary.top_tags && playbookDetail.summary.top_tags.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5">
                {playbookDetail.summary.top_tags.map(([tag, count]) => (
                  <button
                    key={tag}
                    type="button"
                    onClick={() => {
                      setObsFilter(tag);
                      setTab("observations");
                    }}
                    className="rounded-md border border-border bg-secondary/60 px-2 py-0.5 font-mono text-[11px] text-muted-foreground hover:text-foreground cursor-pointer"
                  >
                    #{tag} ({count})
                  </button>
                ))}
              </div>
            )}
            <div
              onClick={handleMarkdownCopyClick}
              className="hespa-md text-sm leading-relaxed"
              dangerouslySetInnerHTML={{ __html: handbookHtml }}
            />
          </div>
        ) : tab === "guides" ? (
          <div className="mx-auto max-w-4xl space-y-4">
            <div className="flex flex-wrap items-center gap-2">
              <Input
                value={topicInput}
                onChange={(e) => setTopicInput(e.target.value)}
                placeholder="Topic tag to synthesize a focused guide (e.g. async-locks)…"
                className="h-8 max-w-sm text-xs"
              />
              <Button
                size="sm"
                variant="secondary"
                disabled={!topicInput.trim()}
                onClick={() => {
                  triggerSynthesize(topicInput.trim());
                  setTopicInput("");
                }}
                className="h-8 text-xs"
              >
                <Sparkles className="h-3.5 w-3.5" />
                Build Guide
              </Button>
            </div>

            {(playbookDetail?.guides || []).length === 0 ? (
              <div className="rounded-lg border border-border bg-card p-6 text-xs text-muted-foreground">
                No emergent topic guides yet. Ingest sources with recurring tags and click{" "}
                <strong className="text-foreground">Synthesize</strong>, or enter a topic above.
              </div>
            ) : (
              <div className="grid gap-2.5 sm:grid-cols-2">
                {playbookDetail?.guides.map((g) => (
                  <button
                    key={g.rel_path}
                    type="button"
                    onClick={() => openDoc(g.rel_path)}
                    className="flex flex-col items-start gap-1 rounded-lg border border-border bg-card p-4 text-left transition-colors hover:bg-accent/50 cursor-pointer"
                  >
                    <span className="text-sm font-medium text-foreground">{g.title}</span>
                    <span className="font-mono text-[11px] text-muted-foreground">{g.rel_path}</span>
                  </button>
                ))}
              </div>
            )}
          </div>
        ) : tab === "observations" ? (
          <div className="mx-auto max-w-5xl space-y-4">
            <div className="flex flex-wrap items-center gap-2">
              <Input
                value={obsFilter}
                onChange={(e) => setObsFilter(e.target.value)}
                placeholder="Filter by title, creator, tag, or stack…"
                className="h-8 max-w-xs text-xs"
              />
              <select
                aria-label="Filter source kind"
                value={kindFilter}
                onChange={(e) => setKindFilter(e.target.value)}
                className="h-8 rounded-md border border-border bg-secondary px-2.5 text-xs text-foreground"
              >
                <option value="all">All media types</option>
                <option value="web_article">Web / Docs / GitHub</option>
                <option value="document">Documents (PDF/DOCX/EPUB)</option>
                <option value="video">Video</option>
                <option value="audio">Audio / Podcasts</option>
                <option value="image">Images / Diagrams</option>
                <option value="codebase">Codebases</option>
                <option value="session">Hespa Sessions</option>
                <option value="text_file">Text / Markdown</option>
              </select>
            </div>

            {filteredObs.length === 0 ? (
              <div className="rounded-lg border border-border bg-card p-6 text-xs text-muted-foreground">
                No observations match this filter yet. Head to{" "}
                <strong className="text-foreground">Ingest & Queue</strong> to add articles, PDFs,
                videos, podcasts, diagrams, codebases, or sessions.
              </div>
            ) : (
              <div className="space-y-2">
                {filteredObs.map((o) => (
                  <button
                    key={o.rel_path}
                    type="button"
                    onClick={() => openDoc(o.rel_path)}
                    className="flex w-full flex-col gap-2 rounded-lg border border-border bg-card p-3.5 text-left transition-colors hover:bg-accent/50 cursor-pointer"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="text-sm font-medium text-foreground">{o.title}</span>
                      <div className="flex items-center gap-1.5">
                        <SourceKindBadge kind={o.source_kind} />
                        {o.skill_level && (
                          <Badge variant="outline" className="font-mono text-[11px]">
                            {o.skill_level}
                          </Badge>
                        )}
                        {o.duration && (
                          <span className="font-mono text-[11px] text-muted-foreground">
                            {o.duration}
                          </span>
                        )}
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                      <span>{o.creator}</span>
                      {o.stack.length > 0 && (
                        <>
                          <span>·</span>
                          <span className="font-mono text-[11px]">{o.stack.join(", ")}</span>
                        </>
                      )}
                    </div>
                    {o.tags.length > 0 && (
                      <div className="flex flex-wrap gap-1">
                        {o.tags.slice(0, 8).map((t) => (
                          <span
                            key={t}
                            className="rounded bg-secondary px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground"
                          >
                            {t}
                          </span>
                        ))}
                      </div>
                    )}
                  </button>
                ))}
              </div>
            )}
          </div>
        ) : tab === "search" ? (
          <div className="mx-auto max-w-4xl space-y-6">
            {/* Chapter-Level FTS5 BM25 Search */}
            <div className="space-y-3 rounded-xl border border-border bg-card p-4">
              <div className="flex items-center justify-between">
                <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                  Instant Chapter FTS5 BM25 Search
                </h3>
                <label className="flex items-center gap-1.5 text-xs text-muted-foreground">
                  <input
                    type="checkbox"
                    checked={searchContext}
                    onChange={(e) => setSearchContext(e.target.checked)}
                  />
                  Full chapter context
                </label>
              </div>
              <div className="flex gap-2">
                <Input
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  onKeyDown={(e) => e.key === "Enter" && runSearch()}
                  placeholder="Search workflows, APIs, parameters, anti-patterns…"
                  className="h-9 text-xs"
                />
                <Button size="sm" onClick={runSearch} className="h-9 px-4 text-xs">
                  <Search className="h-3.5 w-3.5" />
                  Search
                </Button>
                {playbookSearchHits && (
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={clearPlaybookSearch}
                    className="h-9 text-xs"
                  >
                    Clear
                  </Button>
                )}
              </div>

              {playbookSearchHits && (
                <div className="space-y-2.5 pt-2">
                  {playbookSearchHits.length === 0 ? (
                    <div className="text-xs text-muted-foreground">No matching chapters found.</div>
                  ) : (
                    playbookSearchHits.map((h, idx) => (
                      <div
                        key={`${h.rel_path}-${h.chapter_index}-${idx}`}
                        className="space-y-1.5 rounded-lg border border-border bg-background p-3"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <button
                            type="button"
                            onClick={() => openDoc(h.rel_path)}
                            className="text-left text-xs font-semibold text-foreground hover:underline cursor-pointer"
                          >
                            {h.title}
                          </button>
                          <span className="font-mono text-[11px] text-muted-foreground">
                            {h.rel_path}
                            {h.time_range ? ` · ${h.time_range}` : ""}
                          </span>
                        </div>
                        <p className="text-xs text-muted-foreground">{h.snippet}</p>
                      </div>
                    ))
                  )}
                </div>
              )}
            </div>

            {/* Grounded Expert Consult */}
            <div className="space-y-3 rounded-xl border border-border bg-card p-4">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                Ask Playbook (Grounded Consult with Citations)
              </h3>
              <div className="flex gap-2">
                <Input
                  value={consultQuestion}
                  onChange={(e) => setConsultQuestion(e.target.value)}
                  onKeyDown={(e) => e.key === "Enter" && runConsult()}
                  placeholder="Ask a practical question grounded strictly in this Playbook…"
                  className="h-9 text-xs"
                />
                <Button
                  size="sm"
                  onClick={runConsult}
                  disabled={!consultQuestion.trim() || playbookConsultLoading}
                  className="h-9 px-4 text-xs"
                >
                  {playbookConsultLoading ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Send className="h-3.5 w-3.5" />
                  )}
                  {playbookConsultLoading ? "Consulting…" : "Consult"}
                </Button>
              </div>
              {playbookConsult && playbookConsult.playbook === activePlaybook && (
                <div className="space-y-3 rounded-lg border border-border bg-background p-4">
                  <div
                    onClick={handleMarkdownCopyClick}
                    className="hespa-md text-sm leading-relaxed"
                    dangerouslySetInnerHTML={{ __html: consultHtml }}
                  />
                  {playbookConsult.citations.length > 0 && (
                    <div className="flex flex-wrap gap-1.5 border-t border-border pt-2.5">
                      {playbookConsult.citations.map((c, i) => (
                        <button
                          key={`${c.rel_path}-${i}`}
                          type="button"
                          onClick={() => openDoc(c.rel_path)}
                          className="rounded border border-border bg-secondary px-2 py-0.5 font-mono text-[11px] text-muted-foreground hover:text-foreground cursor-pointer"
                        >
                          {c.title}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        ) : (
          /* Ingest & Queue Tab */
          <div className="mx-auto max-w-4xl space-y-6">
            {/* Multi-Media Source Ingest */}
            <div className="space-y-4 rounded-xl border border-border bg-card p-4">
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                  Multi-Media & Multi-Source Ingest
                </h3>
                <p className="mt-1 text-xs text-muted-foreground">
                  Paste any URL (web article, docs, GitHub repo/issue/PR, RSS/podcast, YouTube/Vimeo
                  video, PDF link) or local file/directory path — or drop PDFs, DOCX, EPUB, audio,
                  video, images, or Markdown files directly below.
                </p>
              </div>

              <div className="grid gap-2.5 sm:grid-cols-3">
                <select
                  aria-label="Execution Backend"
                  value={ingestBotId}
                  onChange={(e) => setIngestBotId(e.target.value)}
                  className="h-8 rounded-md border border-border bg-secondary px-2.5 text-xs text-foreground"
                >
                  <option value="">
                    {playbookCapabilities?.llm_configured
                      ? `Auto: ${playbookCapabilities.llm_model}`
                      : "Auto: Default Bot"}
                  </option>
                  {bots.map((b) => (
                    <option key={b.id} value={b.id}>
                      Bot: {b.name}
                    </option>
                  ))}
                </select>

                <select
                  aria-label="Output language"
                  value={ingestLang}
                  onChange={(e) => setIngestLang(e.target.value)}
                  className="h-8 rounded-md border border-border bg-secondary px-2.5 text-xs text-foreground"
                >
                  <option value="en">Language: English (default)</option>
                  <option value="de">Language: Deutsch</option>
                </select>

                <label className="flex h-8 items-center gap-2 rounded-md border border-border bg-secondary/40 px-2.5 text-xs text-foreground">
                  <input
                    type="checkbox"
                    checked={ingestTextOnly}
                    onChange={(e) => setIngestTextOnly(e.target.checked)}
                  />
                  Text-only (skip frames)
                </label>
              </div>

              <Textarea
                value={ingestTarget}
                onChange={(e) => setIngestTarget(e.target.value)}
                rows={3}
                placeholder="https://… or /path/to/file-or-folder (multiple lines supported for Queue)"
                className="font-mono text-xs"
              />

              <div className="flex flex-wrap items-center gap-2">
                <Button
                  size="sm"
                  disabled={!ingestTarget.trim()}
                  onClick={() => triggerIngest()}
                  className="h-8 text-xs"
                >
                  <Sparkles className="h-3.5 w-3.5" />
                  Ingest Now
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={!ingestTarget.trim()}
                  onClick={addToQueue}
                  className="h-8 text-xs"
                >
                  <Plus className="h-3.5 w-3.5" />
                  Add to Queue
                </Button>
                <input
                  ref={fileInputRef}
                  type="file"
                  multiple
                  className="hidden"
                  onChange={(e) => void handleFileUpload(e.target.files)}
                />
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={uploading}
                  onClick={() => fileInputRef.current?.click()}
                  className="h-8 text-xs"
                >
                  <Upload className="h-3.5 w-3.5" />
                  {uploading ? "Uploading…" : "Upload Media / Docs"}
                </Button>
              </div>

              {/* Distill a Live Hespa Session */}
              {allSessions.length > 0 && (
                <div className="flex flex-wrap items-center gap-2 border-t border-border pt-3">
                  <span className="text-xs text-muted-foreground">Distill Hespa Session:</span>
                  <select
                    aria-label="Session to distill"
                    value={selectedSessionDistill}
                    onChange={(e) => setSelectedSessionDistill(e.target.value)}
                    className="h-8 max-w-xs flex-1 rounded-md border border-border bg-secondary px-2.5 text-xs text-foreground"
                  >
                    <option value="">Select a session…</option>
                    {allSessions.map((s) => (
                      <option key={s.id} value={s.id}>
                        {s.label}
                      </option>
                    ))}
                  </select>
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={!selectedSessionDistill}
                    onClick={() => triggerIngest(`session:${selectedSessionDistill}`)}
                    className="h-8 text-xs"
                  >
                    Distill Session
                  </Button>
                </div>
              )}
            </div>

            {/* Batch Queue */}
            <div className="space-y-3 rounded-xl border border-border bg-card p-4">
              <div className="flex items-center justify-between gap-2">
                <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                  Batch Queue ({pendingQueue.length} pending)
                </h3>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={pendingQueue.length === 0}
                  onClick={() => {
                    sendFrame({
                      type: "run_playbook_queue",
                      playbook: activePlaybook,
                      bot_id: ingestBotId || null,
                      lang: ingestLang,
                      synthesize_after: true,
                    });
                    showToast(`Running queue for ${activePlaybook}…`, true);
                  }}
                  className="h-7 text-xs"
                >
                  Run Queue & Synthesize
                </Button>
              </div>
              {pendingQueue.length === 0 ? (
                <div className="text-xs text-muted-foreground">Queue is empty.</div>
              ) : (
                <ul className="space-y-1 font-mono text-xs text-foreground">
                  {pendingQueue.map((line, i) => (
                    <li
                      key={`${line}-${i}`}
                      className="truncate rounded border border-border bg-background px-2.5 py-1.5"
                    >
                      {line}
                    </li>
                  ))}
                </ul>
              )}
            </div>

            {/* Direct Self-Learning Note / Contribution */}
            <div className="space-y-3 rounded-xl border border-border bg-card p-4">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
                Quick Craft Note / Direct Contribution
              </h3>
              <Input
                value={contribTitle}
                onChange={(e) => setContribTitle(e.target.value)}
                placeholder="Title (e.g. Zero-copy buffer pooling pattern)"
                className="h-8 text-xs"
              />
              <div className="grid gap-2 sm:grid-cols-2">
                <Input
                  value={contribTags}
                  onChange={(e) => setContribTags(e.target.value)}
                  placeholder="Tags (comma-separated, e.g. memory, perf)"
                  className="h-8 text-xs"
                />
                <Input
                  value={contribStack}
                  onChange={(e) => setContribStack(e.target.value)}
                  placeholder="Stack (comma-separated, e.g. Rust 1.89, Tokio)"
                  className="h-8 text-xs"
                />
              </div>
              <Textarea
                value={contribBody}
                onChange={(e) => setContribBody(e.target.value)}
                rows={4}
                placeholder="Write concrete steps, parameters, code recipe, or anti-pattern in Markdown…"
                className="font-mono text-xs"
              />
              <Button
                size="sm"
                variant="outline"
                disabled={!contribTitle.trim() || !contribBody.trim()}
                onClick={submitContribution}
                className="h-8 text-xs"
              >
                Save to Playbook
              </Button>
            </div>
          </div>
        )}
      </div>

      {/* New Playbook Modal */}
      <Dialog open={newOpen} onOpenChange={setNewOpen}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>New AI Playbook</DialogTitle>
            <DialogDescription>
              Choose a short domain slug (e.g. <code className="font-mono">rust</code>,{" "}
              <code className="font-mono">postgres</code>, <code className="font-mono">shaders</code>
              , <code className="font-mono">devops</code>).
            </DialogDescription>
          </DialogHeader>
          <Input
            autoFocus
            value={newName}
            onChange={(e) => setNewName(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && createPlaybook()}
            placeholder="e.g. rust"
            className="font-mono text-sm"
          />
          <DialogFooter>
            <Button variant="ghost" size="sm" onClick={() => setNewOpen(false)}>
              Cancel
            </Button>
            <Button size="sm" disabled={!newName.trim()} onClick={createPlaybook}>
              Create Playbook
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
