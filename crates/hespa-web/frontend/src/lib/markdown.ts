export function escHtml(str: unknown): string {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function isCompactNumericCell(cellText: string): boolean {
  const plain = String(cellText || "").replace(/[`*_~]/g, "").trim();
  if (!plain || plain.length > 18) return false;
  return /^[~≈<>±+-]?\s*[$€£]?\d[\d.,\s:/-]*\s*(?:%|B|KB|MB|GB|TB|KiB|MiB|GiB|ms|s|m|h|tok|x)?$/i.test(
    plain
  );
}

export function renderInline(raw: string): string {
  // 1. Extract inline code spans first so bold/italic/links wrapping `code` render cleanly.
  const codeTokens: string[] = [];
  let masked = "";
  let i = 0;
  while (i < raw.length) {
    if (raw[i] === "`") {
      let tickLen = 1;
      while (i + tickLen < raw.length && raw[i + tickLen] === "`") tickLen++;
      const delim = "`".repeat(tickLen);
      const end = raw.indexOf(delim, i + tickLen);
      if (end !== -1) {
        let inner = raw.slice(i + tickLen, end);
        if (tickLen > 1 && inner.startsWith(" ") && inner.endsWith(" ") && inner.trim().length > 0) {
          inner = inner.slice(1, -1);
        }
        const idx = codeTokens.length;
        codeTokens.push(`<code>${escHtml(inner)}</code>`);
        masked += `\u0000CODE${idx}\u0000`;
        i = end + tickLen;
        continue;
      }
    }
    masked += raw[i];
    i++;
  }

  // 2. Escape HTML and apply inline formatting across the full line.
  let html = escHtml(masked);
  html = html.replace(
    /\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g,
    '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>'
  );
  html = html.replace(/\*\*([^\n]+?)\*\*/g, "<strong>$1</strong>");
  html = html.replace(/~~([^~\n]+)~~/g, "<del>$1</del>");
  html = html.replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>");

  // 3. Restore safe <code> spans.
  if (codeTokens.length) {
    // eslint-disable-next-line no-control-regex -- NUL delimits the placeholders on purpose
    html = html.replace(/\u0000CODE(\d+)\u0000/g, (_, idx) => codeTokens[Number(idx)] || "");
  }
  return html;
}

export function renderMarkdown(src: string): string {
  if (!src) return "";
  const lines = String(src).replace(/\r\n/g, "\n").split("\n");
  const html: string[] = [];
  let inCode = false;
  let codeLang = "";
  let codeBuf: string[] = [];
  let listType: "ul" | "ol" | null = null;
  let paraBuf: string[] = [];
  let tableBuf: string[] = [];

  const flushPara = () => {
    if (paraBuf.length) {
      html.push(`<p>${paraBuf.map(renderInline).join("<br>")}</p>`);
      paraBuf = [];
    }
  };
  const flushList = () => {
    if (listType) {
      html.push(`</${listType}>`);
      listType = null;
    }
  };
  const flushTable = () => {
    if (!tableBuf.length) return;
    const rows = tableBuf.map((r) =>
      r.replace(/^\||\|$/g, "").split("|").map((c) => c.trim())
    );
    if (rows.length >= 2 && rows[1].every((c) => /^:?-{2,}:?$/.test(c))) {
      const colCount = rows[0].length;
      const bodyRows = rows.slice(2);
      const numericCols = Array.from(
        { length: colCount },
        (_, ci) =>
          bodyRows.length > 0 && bodyRows.every((r) => !r[ci] || isCompactNumericCell(r[ci]))
      );
      const head = rows[0]
        .map((c, ci) => `<th${numericCols[ci] ? ' class="num-cell"' : ""}>${renderInline(c)}</th>`)
        .join("");
      const body = bodyRows
        .map(
          (row) =>
            `<tr>${row
              .map(
                (c, ci) =>
                  `<td${numericCols[ci] || isCompactNumericCell(c) ? ' class="num-cell"' : ""}>${renderInline(c)}</td>`
              )
              .join("")}</tr>`
        )
        .join("");
      html.push(`<div class="md-table-wrap"><table><thead><tr>${head}</tr></thead><tbody>${body}</tbody></table></div>`);
    } else {
      for (const rawRow of tableBuf) paraBuf.push(rawRow);
      flushPara();
    }
    tableBuf = [];
  };
  const flushCode = () => {
    const codeStr = codeBuf.join("\n");
    const langLabel = escHtml(codeLang || "code");
    html.push(
      `<div class="code-wrap"><div class="code-head"><span>${langLabel}</span>` +
        `<button type="button" class="copy-btn" data-copy="${encodeURIComponent(codeStr)}">copy</button></div>` +
        `<pre><code>${escHtml(codeStr)}</code></pre></div>`
    );
    codeBuf = [];
    codeLang = "";
  };

  for (let idx = 0; idx < lines.length; idx++) {
    const line = lines[idx];
    const fence = line.match(/^\s*```([\w.+-]*)\s*$/);
    if (fence) {
      flushPara();
      flushList();
      flushTable();
      if (!inCode) {
        inCode = true;
        codeLang = fence[1] || "";
        codeBuf = [];
      } else {
        inCode = false;
        flushCode();
      }
      continue;
    }
    if (inCode) {
      codeBuf.push(line);
      continue;
    }

    if (/^\s*\|.+\|\s*$/.test(line)) {
      flushPara();
      flushList();
      tableBuf.push(line.trim());
      continue;
    } else {
      flushTable();
    }

    if (/^\s*$/.test(line)) {
      flushPara();
      flushList();
      continue;
    }

    if (/^\s*([-*_])\1{2,}\s*$/.test(line)) {
      flushPara();
      flushList();
      html.push("<hr>");
      continue;
    }

    const heading = line.match(/^(#{1,4})\s+(.+)$/);
    if (heading) {
      flushPara();
      flushList();
      const lvl = heading[1].length;
      html.push(`<h${lvl}>${renderInline(heading[2])}</h${lvl}>`);
      continue;
    }

    const bq = line.match(/^>\s?(.*)$/);
    if (bq) {
      flushPara();
      flushList();
      html.push(`<blockquote>${renderInline(bq[1])}</blockquote>`);
      continue;
    }

    const ul = line.match(/^\s*[-*+]\s+(.+)$/);
    if (ul) {
      flushPara();
      if (listType !== "ul") {
        flushList();
        listType = "ul";
        html.push("<ul>");
      }
      html.push(`<li>${renderInline(ul[1])}</li>`);
      continue;
    }

    const ol = line.match(/^\s*\d+\.\s+(.+)$/);
    if (ol) {
      flushPara();
      if (listType !== "ol") {
        flushList();
        listType = "ol";
        html.push("<ol>");
      }
      html.push(`<li>${renderInline(ol[1])}</li>`);
      continue;
    }

    flushList();
    paraBuf.push(line);
  }

  if (inCode) flushCode();
  flushTable();
  flushPara();
  flushList();
  return html.join("");
}

export interface DiffRow {
  type: "add" | "del" | "ctx";
  line: string;
}

export function computeLineDiff(oldStr: unknown, newStr: unknown): DiffRow[] {
  const a = String(oldStr ?? "").split("\n");
  const b = String(newStr ?? "").split("\n");
  if (a.length * b.length > 40000) {
    return [
      ...a.map((line) => ({ type: "del" as const, line })),
      ...b.map((line) => ({ type: "add" as const, line })),
    ];
  }
  const m = a.length;
  const n = b.length;
  const dp = Array.from({ length: m + 1 }, () => new Uint16Array(n + 1));
  for (let i = m - 1; i >= 0; i--) {
    for (let j = n - 1; j >= 0; j--) {
      dp[i][j] =
        a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const rows: DiffRow[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (a[i] === b[j]) {
      rows.push({ type: "ctx", line: a[i] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      rows.push({ type: "del", line: a[i] });
      i++;
    } else {
      rows.push({ type: "add", line: b[j] });
      j++;
    }
  }
  while (i < m) rows.push({ type: "del", line: a[i++] });
  while (j < n) rows.push({ type: "add", line: b[j++] });
  return rows;
}
