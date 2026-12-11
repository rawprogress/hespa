import React, { useMemo, useState } from "react";
import { diffHeading, diffStats, type DiffLine, type FileDiff } from "@/lib/diff";
import { highlightLine, languageFor, type HighlightState } from "@/lib/highlight";
import { computeLineDiff } from "@/lib/markdown";

/** Lines shown before "Show all" (long writes and patches stay compact). */
const COLLAPSED_LINES = 200;

const DiffRows = React.memo(function DiffRows({ lines, path }: { lines: DiffLine[]; path: string }) {
  const rows = useMemo(() => {
    const lang = languageFor(path);
    const state: HighlightState = { inBlockComment: false };
    return lines.map((l) => ({
      kind: l.kind,
      tokens: l.kind === "hunk" ? [{ text: l.text }] : highlightLine(l.text, lang, state),
    }));
  }, [lines, path]);
  return (
    <>
      {rows.map((r, i) => (
        <div key={i} className={`diff-line ${r.kind}`} data-diff={r.kind}>
          <span className="diff-sign">{r.kind === "add" ? "+" : r.kind === "del" ? "-" : " "}</span>
          <span>
            {r.tokens.map((t, j) =>
              t.cls ? (
                <span key={j} className={`tok-${t.cls}`}>
                  {t.text}
                </span>
              ) : (
                <React.Fragment key={j}>{t.text}</React.Fragment>
              )
            )}
          </span>
        </div>
      ))}
    </>
  );
});

/** One file's diff with syntax highlighting; long diffs start collapsed. */
export const FileDiffView = React.memo(function FileDiffView({
  diff,
  showHeading = true,
}: {
  diff: FileDiff;
  showHeading?: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const stats = useMemo(() => diffStats([diff]), [diff]);
  const shown = expanded ? diff.lines : diff.lines.slice(0, COLLAPSED_LINES);
  const hidden = diff.lines.length - shown.length;
  return (
    <div className="space-y-1">
      {showHeading && (
        <div className="flex min-w-0 items-center gap-2 font-mono text-[11px] font-medium text-muted-foreground">
          <span className="min-w-0 truncate">{diffHeading(diff)}</span>
          <span className="shrink-0 tabular-nums text-emerald-600 dark:text-emerald-400">+{stats.add}</span>
          <span className="shrink-0 tabular-nums text-destructive">-{stats.del}</span>
        </div>
      )}
      <div className="diff-block" data-testid="diff-block">
        {diff.lines.length === 0 ? (
          <div className="diff-line ctx">
            <span className="diff-sign"> </span>
            <span>(no content)</span>
          </div>
        ) : (
          <DiffRows lines={shown} path={diff.path} />
        )}
        {hidden > 0 && (
          <button
            type="button"
            className="w-full cursor-pointer border-t border-border px-2.5 py-1 text-left font-sans text-[11px] text-muted-foreground hover:bg-accent/50 hover:text-foreground"
            onClick={() => setExpanded(true)}
          >
            Show all {diff.lines.length} lines ({hidden} more)
          </button>
        )}
      </div>
    </div>
  );
});

/** Every file a tool call changed (`toolFileDiffs`). */
export function ToolDiffs({ diffs }: { diffs: FileDiff[] }) {
  return (
    <div className="space-y-3">
      {diffs.map((d, i) => (
        <FileDiffView key={`${d.path}-${i}`} diff={d} />
      ))}
    </div>
  );
}

/** Compact line diff of `old_string` -> `new_string` (no file context). */
export const DiffBlock = React.memo(function DiffBlock({
  oldStr,
  newStr,
  path = "",
}: {
  oldStr: unknown;
  newStr: unknown;
  path?: string;
}) {
  const diff = useMemo<FileDiff>(
    () => ({
      path,
      label: "",
      lines: computeLineDiff(oldStr, newStr).map((r) => ({ kind: r.type, text: r.line })),
    }),
    [oldStr, newStr, path]
  );
  return <FileDiffView diff={diff} showHeading={false} />;
});
