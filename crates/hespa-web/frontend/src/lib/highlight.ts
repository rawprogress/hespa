/**
 * Tiny line-based syntax highlighter for diffs (keywords, strings, comments, numbers).
 * Deliberately small instead of a full grammar library: diff lines are short, and a
 * rough but fast highlight keeps the bundle lean. Block comments (`/* … *\/`) carry over
 * between lines through `HighlightState`.
 */

export type TokenClass = "k" | "s" | "c" | "n";

export interface Token {
  /** `undefined` for plain text. */
  cls?: TokenClass;
  text: string;
}

export interface HighlightState {
  inBlockComment: boolean;
}

interface LangSpec {
  keywords: Set<string>;
  line: string[];
  block: boolean;
  /** Quote characters that open strings. */
  quotes: string;
}

const words = (s: string) => new Set(s.split(/\s+/).filter(Boolean));

const C_LIKE_BLOCK = true;

const LANGS: Record<string, LangSpec> = {
  rust: {
    keywords: words(
      "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while Some None Ok Err"
    ),
    line: ["//"],
    block: C_LIKE_BLOCK,
    quotes: `"`,
  },
  js: {
    keywords: words(
      "async await break case catch class const continue debugger default delete do else export extends false finally for from function if import in instanceof interface let new null of return static super switch this throw true try type typeof undefined var void while yield enum implements readonly as"
    ),
    line: ["//"],
    block: C_LIKE_BLOCK,
    quotes: `"'\``,
  },
  py: {
    keywords: words(
      "and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield self"
    ),
    line: ["#"],
    block: false,
    quotes: `"'`,
  },
  go: {
    keywords: words(
      "break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var nil true false"
    ),
    line: ["//"],
    block: C_LIKE_BLOCK,
    quotes: `"'\``,
  },
  c: {
    keywords: words(
      "auto break case char class const continue default delete do double else enum extern float for goto if inline int long namespace new nullptr private protected public return short signed sizeof static struct switch template this typedef union unsigned using virtual void volatile while true false bool public static final void package import extends implements throws throw try catch finally"
    ),
    line: ["//"],
    block: C_LIKE_BLOCK,
    quotes: `"'`,
  },
  sh: {
    keywords: words("if then else elif fi for while do done case esac in function return local export set unset echo exit"),
    line: ["#"],
    block: false,
    quotes: `"'`,
  },
  conf: {
    keywords: words("true false null yes no on off"),
    line: ["#"],
    block: false,
    quotes: `"'`,
  },
  json: {
    keywords: words("true false null"),
    line: [],
    block: false,
    quotes: `"`,
  },
  css: {
    keywords: words("important media import from to"),
    line: [],
    block: C_LIKE_BLOCK,
    quotes: `"'`,
  },
  sql: {
    keywords: words(
      "select from where insert into values update set delete create table index on and or not null primary key references join left right inner outer group by order limit as is in exists distinct returning alter add column drop if begin commit"
    ),
    line: ["--"],
    block: C_LIKE_BLOCK,
    quotes: `'"`,
  },
};

const EXT_LANG: Record<string, string> = {
  rs: "rust",
  js: "js",
  jsx: "js",
  ts: "js",
  tsx: "js",
  mjs: "js",
  cjs: "js",
  py: "py",
  go: "go",
  c: "c",
  h: "c",
  cc: "c",
  cpp: "c",
  hpp: "c",
  java: "c",
  kt: "c",
  cs: "c",
  swift: "c",
  sh: "sh",
  bash: "sh",
  zsh: "sh",
  toml: "conf",
  yaml: "conf",
  yml: "conf",
  ini: "conf",
  env: "conf",
  json: "json",
  jsonc: "json",
  css: "css",
  scss: "css",
  sql: "sql",
};

/** Language of a file path (`null`: no highlighting). */
export function languageFor(path: string): string | null {
  const base = String(path || "").split("/").pop() ?? "";
  if (base === "Dockerfile" || base === "Makefile") return "sh";
  const ext = base.includes(".") ? base.split(".").pop()!.toLowerCase() : "";
  return EXT_LANG[ext] ?? null;
}

const MAX_LINE = 400;

/** Tokenizes one line of `lang`; updates `state` for block comments. */
export function highlightLine(text: string, lang: string | null, state: HighlightState): Token[] {
  const spec = lang ? LANGS[lang] : undefined;
  if (!spec || text.length > MAX_LINE) return [{ text }];
  const out: Token[] = [];
  let plain = "";
  const flush = () => {
    if (plain) {
      out.push({ text: plain });
      plain = "";
    }
  };
  let i = 0;
  const n = text.length;
  while (i < n) {
    if (state.inBlockComment) {
      const end = text.indexOf("*/", i);
      const stop = end < 0 ? n : end + 2;
      flush();
      out.push({ cls: "c", text: text.slice(i, stop) });
      if (end >= 0) state.inBlockComment = false;
      i = stop;
      continue;
    }
    const rest = text.slice(i);
    if (spec.block && rest.startsWith("/*")) {
      state.inBlockComment = true;
      continue;
    }
    if (spec.line.some((m) => rest.startsWith(m))) {
      flush();
      out.push({ cls: "c", text: rest });
      break;
    }
    const ch = text[i];
    if (spec.quotes.includes(ch)) {
      // Only the language's own quotes open strings (Rust lifetimes like 'a stay plain).
      let j = i + 1;
      while (j < n && text[j] !== ch) j += text[j] === "\\" ? 2 : 1;
      flush();
      out.push({ cls: "s", text: text.slice(i, Math.min(j + 1, n)) });
      i = Math.min(j + 1, n);
      continue;
    }
    if (/[0-9]/.test(ch) && !/[A-Za-z0-9_]/.test(text[i - 1] ?? "")) {
      const m = /^(0x[0-9a-fA-F_]+|[0-9][0-9_]*(\.[0-9_]+)?([eE][+-]?[0-9]+)?)[a-z0-9]*/.exec(rest);
      if (m) {
        flush();
        out.push({ cls: "n", text: m[0] });
        i += m[0].length;
        continue;
      }
    }
    if (/[A-Za-z_$]/.test(ch)) {
      const m = /^[A-Za-z_$][A-Za-z0-9_$]*/.exec(rest);
      if (m) {
        if (spec.keywords.has(m[0])) {
          flush();
          out.push({ cls: "k", text: m[0] });
        } else {
          plain += m[0];
        }
        i += m[0].length;
        continue;
      }
    }
    plain += ch;
    i++;
  }
  flush();
  return out;
}
