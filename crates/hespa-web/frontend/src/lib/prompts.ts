// Interactive engine prompts: structured questions (`AskUserQuestion`), plan review
// (`ExitPlanMode`) and "always allow" permission suggestions.
//
// Mirrors `crates/hespa-proto/src/prompts.rs` so the Web PWA classifies and renders
// pending `PermissionRequest`s exactly like the TUI, CLI and channels.

/** Claude Code tool that asks the user structured multiple-choice questions. */
export const ASK_USER_QUESTION_TOOL = "AskUserQuestion";
/** Claude Code tool that presents a plan for approval and leaves plan mode. */
export const EXIT_PLAN_MODE_TOOL = "ExitPlanMode";
/** Separator Claude Code expects between the labels of a multi-select answer. */
export const MULTI_SELECT_SEPARATOR = ", ";

/** How a pending `PermissionRequest` is presented. */
export type PromptKind = "permission" | "question" | "plan";

export interface QuestionOption {
  label: string;
  description: string;
}

export interface QuestionSpec {
  /** Full question text; also the key of its answer. */
  question: string;
  /** Short chip label (may be empty). */
  header: string;
  /** Choices; empty for an open free-text question. */
  options: QuestionOption[];
  multiSelect: boolean;
}

function asRecord(v: unknown): Record<string, unknown> | null {
  return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

function asString(v: unknown): string | null {
  return typeof v === "string" ? v : null;
}

/** Classifies a permission request by its tool name and input (`PromptKind::of`). */
export function promptKindOf(toolName: string, input: unknown): PromptKind {
  if (toolName === ASK_USER_QUESTION_TOOL && parseQuestions(input).length > 0) return "question";
  if (toolName === EXIT_PLAN_MODE_TOOL) return "plan";
  return "permission";
}

/** Extracts the questions of an `AskUserQuestion` input; entries without question text are skipped. */
export function parseQuestions(input: unknown): QuestionSpec[] {
  const items = asRecord(input)?.questions;
  if (!Array.isArray(items)) return [];
  const out: QuestionSpec[] = [];
  for (const raw of items) {
    const q = asRecord(raw);
    const question = asString(q?.question)?.trim();
    if (!q || !question) continue;
    const options: QuestionOption[] = [];
    if (Array.isArray(q.options)) {
      for (const rawOpt of q.options) {
        const o = asRecord(rawOpt);
        const label = asString(o?.label);
        if (label === null) continue;
        options.push({ label, description: asString(o?.description) ?? "" });
      }
    }
    out.push({
      question,
      header: asString(q.header) ?? "",
      options,
      multiSelect: q.multiSelect === true,
    });
  }
  return out;
}

/** Joins the selected labels of one question into the answer string Claude Code expects. */
export function joinAnswer(labels: string[]): string {
  return labels
    .map((s) => s.trim())
    .filter((s) => s.length > 0)
    .join(MULTI_SELECT_SEPARATOR);
}

/** The plan markdown of an `ExitPlanMode` input. */
export function planMarkdown(input: unknown): string | null {
  const plan = asString(asRecord(input)?.plan)?.trim();
  return plan ? plan : null;
}

/** Human-readable description of one permission suggestion: Claude Code rules such as
 * `Bash(npm test:*)`, or a `session` grant (its `label`). */
export function describeSuggestion(suggestion: unknown): string | null {
  const s = asRecord(suggestion);
  const kind = asString(s?.type);
  if (!s || !kind) return null;
  switch (kind) {
    case "session": {
      // Grant for the rest of the engine session (Codex `acceptForSession`).
      const label = asString(s.label)?.trim();
      return label ? label : null;
    }
    case "addRules":
    case "replaceRules": {
      if (!Array.isArray(s.rules)) return null;
      const parts: string[] = [];
      for (const rawRule of s.rules) {
        const r = asRecord(rawRule);
        const tool = asString(r?.toolName);
        if (tool === null) continue;
        const content = asString(r?.ruleContent);
        parts.push(content ? `${tool}(${content})` : tool);
      }
      return parts.length ? parts.join(", ") : null;
    }
    case "setMode": {
      const mode = asString(s.mode);
      if (mode === null) return null;
      if (mode === "acceptEdits") return "auto-accept edits";
      if (mode === "bypassPermissions") return "bypass permissions";
      return `mode ${mode}`;
    }
    case "acpPermissionOption": {
      // An ACP agent's own "allow always" option (`session/request_permission`).
      const name = asString(s.name)?.trim();
      return name ? name : null;
    }
    case "addDirectories": {
      if (!Array.isArray(s.directories)) return null;
      const names = s.directories.filter((d): d is string => typeof d === "string");
      return names.length ? `access to ${names.join(", ")}` : null;
    }
    default:
      return null;
  }
}

/**
 * Describes everything an "always allow" answer would grant, or `null` when the engine
 * offered no usable suggestions (then only "allow once" is available).
 */
export function describeSuggestions(suggestions: unknown[] | null | undefined): string | null {
  if (!suggestions?.length) return null;
  const parts = suggestions.map(describeSuggestion).filter((p): p is string => p !== null);
  return parts.length ? parts.join("; ") : null;
}

/** Feedback sent when the user keeps planning without writing any. */
export const DEFAULT_PLAN_FEEDBACK = "Keep planning: the user rejected the plan.";
