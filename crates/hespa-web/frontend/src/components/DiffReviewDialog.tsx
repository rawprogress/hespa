import { useMemo, useState } from "react";
import {
  ExternalLink,
  FileCode2,
  GitBranch,
  GitMerge,
  GitPullRequest,
  Loader2,
  MessageSquarePlus,
  Send,
  Trash2,
  X,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useHespa } from "@/lib/store";
import type { DiffReviewComment } from "@/lib/types";
import { cn } from "@/lib/utils";

interface ParsedPatchLine {
  kind: "meta" | "hunk" | "add" | "del" | "ctx";
  text: string;
  oldLine: number | null;
  newLine: number | null;
}

interface IndexedComment extends DiffReviewComment {
  side: "old" | "new";
}

function parsePatchLines(patch: string): ParsedPatchLine[] {
  const out: ParsedPatchLine[] = [];
  let curOld = 0;
  let curNew = 0;
  for (const line of patch.split("\n")) {
    if (line.startsWith("@@")) {
      const m = line.match(/-(\d+)(?:,\d+)?\s+\+(\d+)/);
      if (m) {
        curOld = Number(m[1]);
        curNew = Number(m[2]);
      }
      out.push({ kind: "hunk", text: line, oldLine: null, newLine: null });
    } else if (
      line.startsWith("diff --git") ||
      line.startsWith("index ") ||
      line.startsWith("--- ") ||
      line.startsWith("+++ ") ||
      line.startsWith("new file") ||
      line.startsWith("deleted file")
    ) {
      out.push({ kind: "meta", text: line, oldLine: null, newLine: null });
    } else if (line.startsWith("+")) {
      out.push({ kind: "add", text: line, oldLine: null, newLine: curNew || null });
      if (curNew > 0) curNew++;
    } else if (line.startsWith("-")) {
      out.push({ kind: "del", text: line, oldLine: curOld || null, newLine: null });
      if (curOld > 0) curOld++;
    } else {
      out.push({
        kind: "ctx",
        text: line,
        oldLine: curOld || null,
        newLine: curNew || null,
      });
      if (curOld > 0) curOld++;
      if (curNew > 0) curNew++;
    }
  }
  return out;
}

export function DiffReviewDialog() {
  const {
    diffReview,
    closeDiffReview,
    startDiffPr,
    confirmAction,
    sendFrame,
    showToast,
  } = useHespa();
  const [selectedIdx, setSelectedIdx] = useState(0);
  const [comments, setComments] = useState<IndexedComment[]>([]);
  const [draftAnchor, setDraftAnchor] = useState<{
    file: string;
    line: number | null;
    side: "old" | "new";
    lineIdx: number;
  } | null>(null);
  const [draftBody, setDraftBody] = useState("");
  const [summary, setSummary] = useState("");

  const files = diffReview?.files ?? [];
  const activeFile = files[selectedIdx] ?? files[0] ?? null;
  const prBusy = Boolean(diffReview?.prBusy);

  const totals = useMemo(() => {
    let add = 0;
    let del = 0;
    for (const f of files) {
      add += f.additions;
      del += f.deletions;
    }
    return { add, del };
  }, [files]);

  const parsedLines = useMemo(
    () => (activeFile ? parsePatchLines(activeFile.patch) : []),
    [activeFile]
  );

  const addComment = () => {
    if (!draftAnchor || !draftBody.trim()) return;
    setComments((prev) => [
      ...prev,
      {
        file: draftAnchor.file,
        line: draftAnchor.line,
        side: draftAnchor.side,
        body: draftBody.trim(),
      },
    ]);
    setDraftBody("");
    setDraftAnchor(null);
  };

  const handleRequestChanges = () => {
    if (!diffReview) return;
    if (comments.length === 0 && !summary.trim()) {
      showToast("Add at least one inline comment or review summary", false);
      return;
    }
    const wireComments: DiffReviewComment[] = comments.map((c) => ({
      file: c.file,
      line: c.line,
      body: c.side === "old" && c.line != null ? `[deleted L${c.line}] ${c.body}` : c.body,
    }));
    sendFrame({
      type: "submit_review_comments",
      session_id: diffReview.sessionId,
      task_id: diffReview.taskId,
      comments: wireComments,
      summary: summary.trim(),
    });
    setComments([]);
    setSummary("");
    closeDiffReview();
    showToast("Sent review comments back to bot", true);
  };

  const handleOpenPr = () => {
    if (!diffReview) return;
    startDiffPr(diffReview.sessionId, diffReview.taskId, summary.trim() || null);
  };

  const handleRebaseMerge = () => {
    if (!diffReview) return;
    sendFrame({
      type: "worktree_action",
      session_id: diffReview.sessionId,
      action: "rebase_merge",
    });
    closeDiffReview();
  };

  const handleDiscard = () => {
    if (!diffReview) return;
    const sid = diffReview.sessionId;
    const branch = diffReview.branch || "this worktree";
    confirmAction({
      title: "Discard Worktree",
      description: `Permanently discard all uncommitted changes and remove branch "${branch}"? This cannot be undone.`,
      confirmLabel: "Discard Worktree",
      destructive: true,
      onConfirm: () => {
        sendFrame({
          type: "worktree_action",
          session_id: sid,
          action: "discard",
        });
        closeDiffReview();
      },
    });
  };

  return (
    <Dialog
      open={Boolean(diffReview)}
      onOpenChange={(o) => {
        if (!o) {
          setDraftAnchor(null);
          setSelectedIdx(0);
          closeDiffReview();
        }
      }}
    >
      <DialogContent className="flex h-[88dvh] max-h-[88dvh] w-[min(1160px,96vw)] max-w-none flex-col gap-0 overflow-hidden p-0">
        <DialogTitle className="sr-only">Worktree Code Review</DialogTitle>

        {/* Top Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3 pr-11">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <GitBranch className="h-4 w-4 text-sky-400 shrink-0" />
            <span className="font-mono text-xs font-semibold text-foreground">
              {diffReview?.branch || "worktree"}
            </span>
            <span className="text-xs text-muted-foreground">→ {diffReview?.baseBranch || "main"}</span>
            <Badge variant="success">+{totals.add}</Badge>
            <Badge variant="destructive">-{totals.del}</Badge>
            <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
              {files.length} files
            </span>
            {diffReview?.prUrl && (
              <a
                href={diffReview.prUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1 rounded-md border border-sky-500/30 bg-sky-500/10 px-2 py-0.5 font-mono text-[11px] text-sky-500 hover:underline"
              >
                PR
                <ExternalLink className="h-3 w-3" />
              </a>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <Button variant="outline" size="xs" disabled={prBusy} onClick={handleOpenPr}>
              {prBusy ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <GitPullRequest className="h-3.5 w-3.5" />
              )}
              Open PR
            </Button>
            <Button variant="success" size="xs" onClick={handleRebaseMerge}>
              <GitMerge className="h-3.5 w-3.5" />
              Rebase & Merge
            </Button>
            <Button variant="destructive" size="xs" onClick={handleDiscard}>
              <Trash2 className="h-3.5 w-3.5" />
              Discard
            </Button>
          </div>
        </div>

        {/* Split Body: Changed File Tree + Interactive Diff */}
        {diffReview?.loading ? (
          <div className="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground">
            <Loader2 className="h-4 w-4 animate-spin" />
            Loading structured diff…
          </div>
        ) : files.length === 0 ? (
          <div className="flex flex-1 items-center justify-center text-xs text-muted-foreground">
            No uncommitted or branch changes detected in this worktree.
          </div>
        ) : (
          <div className="grid min-h-0 flex-1 grid-cols-1 md:grid-cols-[260px_minmax(0,1fr)]">
            {/* File Tree */}
            <div className="max-h-40 overflow-y-auto border-b border-border bg-muted/20 p-2 md:max-h-none md:border-b-0 md:border-r space-y-1">
              {files.map((f, idx) => {
                const cCount = comments.filter((c) => c.file === f.path).length;
                const active = activeFile?.path === f.path;
                return (
                  <button
                    key={f.path}
                    type="button"
                    onClick={() => {
                      setSelectedIdx(idx);
                      setDraftAnchor(null);
                    }}
                    className={cn(
                      "flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors cursor-pointer",
                      active
                        ? "bg-accent text-accent-foreground font-medium"
                        : "text-muted-foreground hover:bg-accent/50 hover:text-foreground"
                    )}
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      <FileCode2 className="h-3.5 w-3.5 shrink-0" />
                      <span className="truncate font-mono">{f.path}</span>
                    </span>
                    <span className="flex shrink-0 items-center gap-1 font-mono text-[10.5px] tabular-nums">
                      {cCount > 0 && <Badge variant="warning">{cCount}</Badge>}
                      <span className="text-emerald-500">+{f.additions}</span>
                      <span className="text-destructive">-{f.deletions}</span>
                    </span>
                  </button>
                );
              })}
            </div>

            {/* File Diff with Click-to-Comment Lines (including deleted lines!) */}
            <div className="flex min-h-0 flex-col overflow-hidden">
              {activeFile && (
                <>
                  <div className="flex items-center justify-between border-b border-border bg-muted/30 px-3.5 py-2">
                    <div className="flex items-center gap-2 font-mono text-xs text-foreground">
                      <Badge variant={activeFile.status === "A" ? "success" : "secondary"}>
                        {activeFile.status}
                      </Badge>
                      <span className="truncate">{activeFile.path}</span>
                    </div>
                    <span className="hidden text-[11px] text-muted-foreground sm:inline">
                      Click any line (added, context, or deleted) to add an inline comment
                    </span>
                  </div>

                  <div className="min-h-0 flex-1 overflow-auto bg-background font-mono text-xs leading-relaxed">
                    {parsedLines.map((line, li) => {
                      const isCommentable = line.kind !== "meta" && line.kind !== "hunk";
                      const side: "old" | "new" = line.newLine == null ? "old" : "new";
                      const anchorLine = line.newLine ?? line.oldLine;
                      const lineComments = comments.filter(
                        (c) =>
                          c.file === activeFile.path &&
                          c.side === side &&
                          c.line === anchorLine &&
                          anchorLine != null
                      );
                      const isAnchoring =
                        draftAnchor?.file === activeFile.path && draftAnchor.lineIdx === li;

                      return (
                        <div key={li}>
                          <div
                            onClick={() => {
                              if (isCommentable) {
                                setDraftAnchor({
                                  file: activeFile.path,
                                  line: anchorLine,
                                  side,
                                  lineIdx: li,
                                });
                                setDraftBody("");
                              }
                            }}
                            className={cn(
                              "group flex items-start gap-2 px-3 py-0.5 whitespace-pre",
                              line.kind === "add" && "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300",
                              line.kind === "del" && "bg-destructive/12 text-destructive",
                              line.kind === "hunk" && "bg-sky-500/10 text-sky-600 dark:text-sky-400 py-1",
                              line.kind === "meta" && "text-muted-foreground/70",
                              isCommentable && "cursor-pointer hover:bg-accent/40"
                            )}
                          >
                            <span className="w-8 shrink-0 select-none text-right text-[10.5px] text-muted-foreground/50 tabular-nums">
                              {line.oldLine ?? ""}
                            </span>
                            <span className="w-8 shrink-0 select-none text-right text-[10.5px] text-muted-foreground/60 tabular-nums">
                              {line.newLine ?? ""}
                            </span>
                            <span className="w-4 shrink-0 opacity-0 group-hover:opacity-100 text-muted-foreground">
                              {isCommentable && <MessageSquarePlus className="h-3.5 w-3.5" />}
                            </span>
                            <span className="flex-1">{line.text}</span>
                          </div>

                          {lineComments.map((c, ci) => (
                            <div
                              key={ci}
                              className="mx-12 my-1.5 flex items-start justify-between gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 font-sans text-xs text-foreground"
                            >
                              <div>
                                <span className="font-mono text-[11px] font-semibold text-amber-600 dark:text-amber-400">
                                  {c.file}:{c.side === "old" ? `-${c.line}` : c.line}
                                </span>
                                <p className="mt-0.5 whitespace-pre-wrap">{c.body}</p>
                              </div>
                              <button
                                type="button"
                                onClick={() =>
                                  setComments((prev) => prev.filter((item) => item !== c))
                                }
                                className="rounded p-0.5 text-muted-foreground hover:text-destructive cursor-pointer"
                                aria-label="Delete comment"
                              >
                                <X className="h-3.5 w-3.5" />
                              </button>
                            </div>
                          ))}

                          {isAnchoring && (
                            <div className="mx-12 my-1.5 flex items-center gap-2 rounded-lg border border-border bg-card p-2 font-sans">
                              <Input
                                autoFocus
                                value={draftBody}
                                onChange={(e) => setDraftBody(e.target.value)}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") {
                                    e.preventDefault();
                                    addComment();
                                  } else if (e.key === "Escape") {
                                    setDraftAnchor(null);
                                  }
                                }}
                                placeholder={`Comment on ${activeFile.path}:${
                                  anchorLine != null
                                    ? side === "old"
                                      ? `-${anchorLine} (deleted)`
                                      : anchorLine
                                    : "file"
                                }…`}
                                className="h-7 text-xs"
                              />
                              <Button size="xs" variant="default" onClick={addComment}>
                                Add
                              </Button>
                              <Button
                                size="xs"
                                variant="ghost"
                                onClick={() => setDraftAnchor(null)}
                              >
                                Cancel
                              </Button>
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                </>
              )}
            </div>
          </div>
        )}

        {/* Bottom Review Action Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border bg-card px-4 py-2.5">
          <Input
            value={summary}
            onChange={(e) => setSummary(e.target.value)}
            placeholder="Optional review summary or PR description…"
            className="h-8 min-w-[220px] flex-1 text-xs"
          />
          <Button
            variant="default"
            size="sm"
            disabled={comments.length === 0 && !summary.trim()}
            onClick={handleRequestChanges}
          >
            <Send className="h-3.5 w-3.5" />
            Request Changes{comments.length > 0 ? ` (${comments.length})` : ""}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
