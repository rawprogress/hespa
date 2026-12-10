import React, { useMemo } from "react";
import { computeLineDiff } from "@/lib/markdown";

/** Compact line diff of an edit tool's `old_string` -> `new_string`. */
export const DiffBlock = React.memo(function DiffBlock({
  oldStr,
  newStr,
}: {
  oldStr: unknown;
  newStr: unknown;
}) {
  const rows = useMemo(() => computeLineDiff(oldStr, newStr), [oldStr, newStr]);
  return (
    <div className="diff-block" data-testid="diff-block">
      {rows.map((r, i) => (
        <div key={i} className={`diff-line ${r.type}`} data-diff={r.type}>
          <span className="diff-sign">{r.type === "add" ? "+" : r.type === "del" ? "-" : " "}</span>
          <span>{r.line}</span>
        </div>
      ))}
    </div>
  );
});
