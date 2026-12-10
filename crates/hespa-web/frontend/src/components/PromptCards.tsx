import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Ban, ClipboardList, MessageCircleQuestion, ShieldAlert, X } from "lucide-react";
import { DiffBlock } from "@/components/DiffBlock";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input, Textarea } from "@/components/ui/input";
import { handleMarkdownCopyClick, isEditTool, summarizeToolInput } from "@/lib/format";
import { renderMarkdown } from "@/lib/markdown";
import {
  DEFAULT_PLAN_FEEDBACK,
  describeSuggestions,
  joinAnswer,
  parseQuestions,
  planMarkdown,
  promptKindOf,
  type QuestionSpec,
} from "@/lib/prompts";
import { useHespa } from "@/lib/store";
import type { PendingPermission, PermissionBehavior, WithdrawnPermission } from "@/lib/types";
import { cn } from "@/lib/utils";

/** Withdrawn prompts fade out on their own after this long. */
const WITHDRAWN_DISMISS_MS = 10_000;

const CARD = "rounded-xl border bg-card p-3.5 shadow-lg space-y-2.5";
const ACTION = "min-h-9 sm:min-h-0";

/**
 * Stack of the active session's pending prompts (permission requests, `AskUserQuestion`
 * questions, `ExitPlanMode` plan reviews) plus recently withdrawn ones, pinned above the
 * composer.
 */
export function PromptStack() {
  const { pendingPermissions, withdrawnPermissions } = useHespa();
  if (pendingPermissions.length === 0 && withdrawnPermissions.length === 0) return null;
  return (
    // Same column as the timeline and composer: padding outside the 780px measure.
    <div className="max-h-[65dvh] w-full overflow-y-auto px-3 pb-2 sm:px-6">
      <div className="mx-auto w-full max-w-[780px] space-y-2">
        {withdrawnPermissions.map((w) => (
          <WithdrawnCard key={w.request_id} perm={w} />
        ))}
        {pendingPermissions.map((p) => (
          <PromptCard key={p.request_id} perm={p} />
        ))}
      </div>
    </div>
  );
}

/**
 * Where a prompt card sends its answer. Defaults to the active session
 * (`respond_permission` / `answer_question`); the Needs-You cockpit routes answers
 * through `needs_you_act` instead.
 */
export interface PromptResponder {
  respond: (behavior: PermissionBehavior) => void;
  answer: (answers: Record<string, string>) => void;
}

function useResponder(perm: PendingPermission, override?: PromptResponder): PromptResponder {
  const { respondPermission, answerQuestion } = useHespa();
  if (override) return override;
  return {
    respond: (behavior) => respondPermission(perm.request_id, behavior),
    answer: (answers) => answerQuestion(perm.request_id, answers),
  };
}

export function PromptCard({
  perm,
  responder,
}: {
  perm: PendingPermission;
  responder?: PromptResponder;
}) {
  const kind = promptKindOf(perm.tool_name, perm.input);
  if (kind === "question") return <QuestionCard perm={perm} responder={responder} />;
  if (kind === "plan") return <PlanCard perm={perm} responder={responder} />;
  return <PermissionCard perm={perm} responder={responder} />;
}

// ── Regular permission ─────────────────────────────────────────────────────────

function PermissionCard({
  perm,
  responder,
}: {
  perm: PendingPermission;
  responder?: PromptResponder;
}) {
  const { respond } = useResponder(perm, responder);
  const [reason, setReason] = useState("");
  const always = useMemo(() => describeSuggestions(perm.suggestions), [perm.suggestions]);
  const edit = isEditTool(perm.tool_name, perm.input);
  const inputObj =
    perm.input && typeof perm.input === "object"
      ? (perm.input as Record<string, unknown>)
      : null;
  const deny = () => respond({ kind: "reject", reason: reason.trim() || null });

  return (
    <section
      aria-label={`Permission required: ${perm.tool_name}`}
      className={cn(CARD, "border-amber-500/40")}
    >
      <div className="flex items-center gap-2">
        <ShieldAlert className="h-4 w-4 shrink-0 text-amber-500" />
        <span className="text-xs font-semibold text-foreground">Permission required</span>
        <Badge variant="warning">{perm.tool_name}</Badge>
      </div>

      {edit && inputObj && typeof inputObj.old_string === "string" ? (
        <DiffBlock oldStr={inputObj.old_string} newStr={inputObj.new_string} />
      ) : (
        (perm.description || perm.input != null) && (
          <pre className="max-h-36 overflow-auto whitespace-pre-wrap rounded-md border border-border bg-background p-2 font-mono text-xs text-muted-foreground">
            {perm.description ||
              (typeof perm.input === "string" ? perm.input : JSON.stringify(perm.input, null, 2))}
          </pre>
        )
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Button
          variant="success"
          size="sm"
          onClick={() => respond({ kind: "allow_once" })}
          className={ACTION}
        >
          Allow once
        </Button>
        {always && (
          <Button
            variant="default"
            size="sm"
            onClick={() => respond({ kind: "allow_always" })}
            title={`Always allow: ${always}`}
            aria-label={`Always allow ${always}`}
            className={cn(ACTION, "max-w-full")}
          >
            <span>Always allow</span>
            <span className="min-w-0 max-w-[18rem] truncate font-mono text-[11px] opacity-75">
              {always}
            </span>
          </Button>
        )}
        <Button variant="destructive" size="sm" onClick={deny} className={ACTION}>
          Deny
        </Button>
        <Input
          value={reason}
          onChange={(e) => setReason(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              deny();
            }
          }}
          aria-label="Deny reason"
          placeholder="Optional deny reason…"
          className="h-8 min-w-[160px] flex-1 text-xs sm:h-7"
        />
      </div>
    </section>
  );
}

// ── AskUserQuestion ────────────────────────────────────────────────────────────

interface QuestionDraft {
  /** Selected option labels (single-select holds at most one). */
  selected: string[];
  /** "Other" chosen (always implied for questions without options). */
  other: boolean;
  otherText: string;
}

const EMPTY_DRAFT: QuestionDraft = { selected: [], other: false, otherText: "" };

/** The answer string for one question, or "" while it is unanswered. */
function draftAnswer(q: QuestionSpec, d: QuestionDraft): string {
  const otherText = d.otherText.trim();
  if (q.options.length === 0) return otherText;
  if (!q.multiSelect) return d.other ? otherText : (d.selected[0] ?? "");
  // Keep the options' own order regardless of click order.
  const labels = q.options.map((o) => o.label).filter((l) => d.selected.includes(l));
  return joinAnswer(d.other ? [...labels, otherText] : labels);
}

function QuestionCard({
  perm,
  responder,
}: {
  perm: PendingPermission;
  responder?: PromptResponder;
}) {
  const { respond, answer } = useResponder(perm, responder);
  const questions = useMemo(() => parseQuestions(perm.input), [perm.input]);
  const [drafts, setDrafts] = useState<QuestionDraft[]>(() => questions.map(() => EMPTY_DRAFT));
  const answers = questions.map((q, i) => draftAnswer(q, drafts[i] ?? EMPTY_DRAFT));
  const answeredCount = answers.filter((a) => a.trim().length > 0).length;
  const complete = answeredCount === questions.length;

  const update = (i: number, fn: (d: QuestionDraft) => QuestionDraft) =>
    setDrafts((prev) =>
      questions.map((_, j) => {
        const cur = prev[j] ?? EMPTY_DRAFT;
        return j === i ? fn(cur) : cur;
      })
    );

  const submit = () => {
    if (!complete) return;
    const map: Record<string, string> = {};
    questions.forEach((q, i) => {
      map[q.question] = answers[i];
    });
    answer(map);
  };

  return (
    <section
      aria-label={questions.length === 1 ? "Question" : `${questions.length} questions`}
      className={cn(CARD, "border-foreground/15")}
    >
      <div className="flex items-center gap-2">
        <MessageCircleQuestion className="h-4 w-4 shrink-0 text-foreground" />
        <span className="text-xs font-semibold text-foreground">
          {questions.length === 1 ? "Question" : `${questions.length} questions`}
        </span>
        {questions.length > 1 && (
          <span className="ml-auto font-mono text-[11px] tabular-nums text-muted-foreground">
            {answeredCount}/{questions.length} answered
          </span>
        )}
      </div>

      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        {questions.map((q, i) => (
          <QuestionField
            key={`${i}-${q.question}`}
            q={q}
            draft={drafts[i] ?? EMPTY_DRAFT}
            onChange={(fn) => update(i, fn)}
            onSubmit={submit}
          />
        ))}

        <div className="flex flex-wrap items-center gap-2 pt-0.5">
          <Button type="submit" variant="default" size="sm" disabled={!complete} className={ACTION}>
            Submit {questions.length > 1 ? "answers" : "answer"}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() =>
              respond({
                kind: "reject",
                reason: "The user declined to answer.",
              })
            }
            className={ACTION}
          >
            Decline
          </Button>
          {!complete && (
            <span className="text-[11px] text-muted-foreground">
              {questions.length > 1 ? "Answer every question to submit" : "Pick an answer to submit"}
            </span>
          )}
        </div>
      </form>
    </section>
  );
}

const OPTION_ROW =
  "flex min-h-9 cursor-pointer items-start gap-2.5 rounded-md border border-border px-2.5 py-1.5 transition-colors hover:bg-accent/50 has-[:checked]:border-foreground/30 has-[:checked]:bg-accent has-[:focus-visible]:ring-2 has-[:focus-visible]:ring-ring sm:min-h-0";
const OPTION_INPUT =
  "mt-[3px] h-3.5 w-3.5 shrink-0 cursor-pointer accent-foreground focus-visible:outline-none";

function QuestionField({
  q,
  draft,
  onChange,
  onSubmit,
}: {
  q: QuestionSpec;
  draft: QuestionDraft;
  onChange: (fn: (d: QuestionDraft) => QuestionDraft) => void;
  onSubmit: () => void;
}) {
  const groupName = useId();
  const otherRef = useRef<HTMLInputElement | null>(null);
  const freeTextOnly = q.options.length === 0;
  const inputType = q.multiSelect ? "checkbox" : "radio";

  const toggleOption = (label: string, checked: boolean) =>
    onChange((d) =>
      q.multiSelect
        ? {
            ...d,
            selected: checked
              ? [...d.selected.filter((l) => l !== label), label]
              : d.selected.filter((l) => l !== label),
          }
        : { ...d, selected: checked ? [label] : [], other: false }
    );

  const setOther = (checked: boolean) =>
    onChange((d) => ({
      ...d,
      other: checked,
      selected: q.multiSelect || !checked ? d.selected : [],
    }));

  return (
    <fieldset className="min-w-0 space-y-1.5">
      <legend className="mb-1.5 flex flex-wrap items-center gap-1.5 text-[13px] font-medium leading-snug text-foreground">
        {q.header && <Badge variant="secondary">{q.header}</Badge>}
        <span className="min-w-0 break-words">{q.question}</span>
        {q.multiSelect && (
          <span className="text-[11px] font-normal text-muted-foreground">Select all that apply</span>
        )}
      </legend>

      {freeTextOnly ? (
        <Input
          value={draft.otherText}
          onChange={(e) => onChange((d) => ({ ...d, otherText: e.target.value }))}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              onSubmit();
            }
          }}
          aria-label={q.question}
          placeholder="Type your answer…"
          className="h-9 text-[13px] sm:h-8"
        />
      ) : (
        <div className="grid gap-1.5" role={q.multiSelect ? "group" : "radiogroup"}>
          {q.options.map((o) => (
            <label key={o.label} className={OPTION_ROW}>
              <input
                type={inputType}
                name={groupName}
                value={o.label}
                checked={draft.selected.includes(o.label)}
                onChange={(e) => toggleOption(o.label, e.target.checked)}
                className={OPTION_INPUT}
              />
              <span className="min-w-0">
                <span className="block break-words text-[13px] text-foreground">{o.label}</span>
                {o.description && (
                  <span className="block break-words text-xs text-muted-foreground">
                    {o.description}
                  </span>
                )}
              </span>
            </label>
          ))}
          <div className={cn(OPTION_ROW, "items-center")}>
            <input
              id={`${groupName}-other`}
              type={inputType}
              name={groupName}
              value="__other__"
              checked={draft.other}
              onChange={(e) => {
                setOther(e.target.checked);
                if (e.target.checked) otherRef.current?.focus();
              }}
              className={cn(OPTION_INPUT, "mt-0")}
            />
            <label
              htmlFor={`${groupName}-other`}
              className="shrink-0 cursor-pointer text-[13px] text-foreground"
            >
              Other
            </label>
            <Input
              ref={otherRef}
              value={draft.otherText}
              onChange={(e) => {
                const text = e.target.value;
                onChange((d) => ({
                  ...d,
                  otherText: text,
                  other: text.trim().length > 0 ? true : d.other,
                  selected: !q.multiSelect && text.trim().length > 0 ? [] : d.selected,
                }));
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  onSubmit();
                }
              }}
              aria-label={`Other answer: ${q.question}`}
              placeholder="Type your own answer…"
              className="h-7 min-w-0 flex-1 border-transparent bg-transparent px-1.5 text-[13px] shadow-none focus-visible:border-input focus-visible:bg-background"
            />
          </div>
        </div>
      )}
    </fieldset>
  );
}

// ── ExitPlanMode ───────────────────────────────────────────────────────────────

function PlanCard({
  perm,
  responder,
}: {
  perm: PendingPermission;
  responder?: PromptResponder;
}) {
  const { respond } = useResponder(perm, responder);
  const plan = useMemo(() => planMarkdown(perm.input), [perm.input]);
  const planHtml = useMemo(() => (plan ? renderMarkdown(plan) : ""), [plan]);
  const [feedbackOpen, setFeedbackOpen] = useState(false);
  const [feedback, setFeedback] = useState("");
  const feedbackRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    if (feedbackOpen) feedbackRef.current?.focus();
  }, [feedbackOpen]);

  const keepPlanning = () =>
    respond({
      kind: "reject",
      reason: feedback.trim() || DEFAULT_PLAN_FEEDBACK,
    });

  return (
    <section aria-label="Plan review" className={cn(CARD, "border-foreground/15")}>
      <div className="flex items-center gap-2">
        <ClipboardList className="h-4 w-4 shrink-0 text-foreground" />
        <span className="text-xs font-semibold text-foreground">Plan ready for review</span>
      </div>

      {plan ? (
        <div
          onClick={handleMarkdownCopyClick}
          className="hespa-md max-h-[40dvh] overflow-y-auto rounded-md border border-border bg-background px-3 py-2 text-[13px]"
          dangerouslySetInnerHTML={{ __html: planHtml }}
        />
      ) : (
        <p className="text-xs text-muted-foreground">The engine did not include any plan text.</p>
      )}

      {feedbackOpen ? (
        <div className="space-y-2">
          <Textarea
            ref={feedbackRef}
            value={feedback}
            onChange={(e) => setFeedback(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                e.preventDefault();
                keepPlanning();
              } else if (e.key === "Escape") {
                e.preventDefault();
                setFeedbackOpen(false);
              }
            }}
            aria-label="Plan feedback"
            placeholder="What should change in the plan? (optional)"
            className="min-h-[64px] text-[13px]"
          />
          <div className="flex flex-wrap items-center gap-2">
            <Button variant="default" size="sm" onClick={keepPlanning} className={ACTION}>
              Send feedback
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setFeedbackOpen(false)}
              className={ACTION}
            >
              Back
            </Button>
            <span className="hidden text-[11px] text-muted-foreground sm:inline">
              ⌘/Ctrl+Enter to send
            </span>
          </div>
        </div>
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="default"
            size="sm"
            onClick={() => respond({ kind: "allow_always" })}
            className={ACTION}
          >
            Approve &amp; auto-accept edits
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => respond({ kind: "allow_once" })}
            className={ACTION}
          >
            Approve, review edits manually
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => setFeedbackOpen(true)}
            className={ACTION}
          >
            Keep planning
          </Button>
        </div>
      )}
    </section>
  );
}

// ── Withdrawn ──────────────────────────────────────────────────────────────────

function withdrawnTitle(perm: PendingPermission): string {
  switch (promptKindOf(perm.tool_name, perm.input)) {
    case "question":
      return parseQuestions(perm.input)[0]?.question ?? "Question";
    case "plan":
      return "Plan review";
    default: {
      const summary = summarizeToolInput(perm.tool_name, perm.input);
      return summary ? `${perm.tool_name} · ${summary}` : perm.tool_name;
    }
  }
}

function WithdrawnCard({ perm }: { perm: WithdrawnPermission }) {
  const { dismissWithdrawnPermission } = useHespa();
  const id = perm.request_id;

  useEffect(() => {
    const t = window.setTimeout(() => dismissWithdrawnPermission(id), WITHDRAWN_DISMISS_MS);
    return () => window.clearTimeout(t);
  }, [id, dismissWithdrawnPermission]);

  return (
    <div
      role="status"
      className="flex items-center gap-2 rounded-xl border border-dashed border-border bg-card/60 px-3 py-2 text-muted-foreground opacity-70"
    >
      <Ban className="h-3.5 w-3.5 shrink-0" />
      <Badge variant="outline">Withdrawn</Badge>
      <span className="min-w-0 flex-1 truncate text-xs" title={perm.reason || undefined}>
        {withdrawnTitle(perm)}
        {perm.reason && <span className="text-muted-foreground/80"> — {perm.reason}</span>}
      </span>
      <Button
        variant="ghost"
        size="icon"
        className="h-6 w-6"
        onClick={() => dismissWithdrawnPermission(id)}
        aria-label="Dismiss withdrawn prompt"
      >
        <X className="h-3.5 w-3.5" />
      </Button>
    </div>
  );
}
