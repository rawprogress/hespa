/* eslint-disable react-refresh/only-export-components -- the bot form exports its helpers next to the fields */
import { useState } from "react";
import { AlertCircle, Check, CheckCircle2, Copy, XCircle } from "lucide-react";
import { NativeSelect } from "@/components/ui/input";
import { ACP_CUSTOM, type AcpDraft } from "@/lib/acp";
import { ENDPOINT_ENGINE, type EngineChoice } from "@/lib/endpoint";
import {
  DEFAULT_PERMISSION_MODE,
  OPENCODE_INSTALL_COMMAND,
  PERMISSION_MODES,
  endpointReadiness,
  engineReadiness,
  fixCommand,
  permissionModeInfo,
  type EngineReadiness,
} from "@/lib/readiness";
import type { EngineAvailability, EngineKind, PermissionMode } from "@/lib/types";

export const ENGINE_LABELS: Record<EngineKind, string> = {
  claude_code: "Claude Code",
  codex: "Codex CLI",
  gemini: "Gemini CLI",
  antigravity: "Antigravity CLI",
  acp: "ACP agent",
};

export function engineChoiceLabel(choice: EngineChoice): string {
  return choice === ENDPOINT_ENGINE ? "OpenAI-compatible endpoint" : ENGINE_LABELS[choice];
}

/** Readiness of a bot-form engine choice and the command that fixes it. */
export function choiceReadiness(
  engines: EngineAvailability[],
  choice: EngineChoice,
  acp?: AcpDraft | null
): { readiness: EngineReadiness; fix: string | null; name: string } {
  if (choice === ENDPOINT_ENGINE) {
    const readiness = endpointReadiness(engines);
    return {
      readiness,
      fix: readiness === "missing" ? OPENCODE_INSTALL_COMMAND : null,
      name: "OpenCode (needed for endpoint bots)",
    };
  }
  const preset = choice === "acp" && acp && acp.choice !== ACP_CUSTOM ? acp.choice : "";
  const readiness = engineReadiness(engines, choice, preset);
  return {
    readiness,
    fix: fixCommand(choice, readiness),
    name: choice === "acp" && preset ? `ACP agent \`${preset}\`` : ENGINE_LABELS[choice],
  };
}

/** Permission select with a plain sentence saying what the bot may do without asking. */
export function PermissionModeField({
  id,
  value,
  onChange,
  label = "Permissions",
}: {
  id?: string;
  value: PermissionMode;
  onChange: (mode: PermissionMode) => void;
  label?: string;
}) {
  const info = permissionModeInfo(value);
  return (
    <div className="space-y-1">
      <label htmlFor={id} className="text-xs font-medium text-foreground">
        {label}
      </label>
      <NativeSelect
        id={id}
        value={value}
        onChange={(e) => onChange(e.target.value as PermissionMode)}
      >
        {PERMISSION_MODES.map((m) => (
          <option key={m.value} value={m.value}>
            {m.value === DEFAULT_PERMISSION_MODE ? `${m.label} · default` : m.label}
          </option>
        ))}
      </NativeSelect>
      <p className="text-[11.5px] leading-snug text-muted-foreground" data-testid="permission-description">
        {info.description}
      </p>
    </div>
  );
}

/** Copyable command chip. */
export function CommandChip({ command }: { command: string }) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard can be unavailable (insecure origin); the command stays selectable.
    }
  };
  return (
    <span className="mt-1 flex items-center justify-between gap-2 rounded-md border border-border/70 bg-background px-2 py-1">
      <code className="truncate font-mono text-[11px] text-foreground select-all">{command}</code>
      <button
        type="button"
        onClick={copy}
        className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
        title="Copy command"
      >
        {copied ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
        {copied ? "Copied" : "Copy"}
      </button>
    </span>
  );
}

/** Whether the engine can run: ready, needs a sign-in (warning) or not installed
 * (creation is blocked), with the command that fixes it. Nothing for `unknown`. */
export function EngineReadinessNote({
  name,
  readiness,
  fix,
  detail,
  blocking = true,
}: {
  name: string;
  readiness: EngineReadiness;
  fix: string | null;
  /** Shown after "ready" (version, model count). */
  detail?: string;
  /** Whether a missing engine blocks the form (New Bot, onboarding) or only warns (Edit Bot). */
  blocking?: boolean;
}) {
  if (readiness === "unknown") return null;
  if (readiness === "ready") {
    return (
      <div
        className="flex items-center gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1.5 text-xs text-emerald-600 dark:text-emerald-400"
        data-testid="engine-readiness"
        data-readiness="ready"
      >
        <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">
          {name} is ready{detail ? ` (${detail})` : ""}
        </span>
      </div>
    );
  }
  const missing = readiness === "missing";
  return (
    <div
      className={
        missing
          ? "flex items-start gap-2 rounded-lg border border-destructive/35 bg-destructive/10 px-2.5 py-1.5 text-xs text-destructive"
          : "flex items-start gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-600 dark:text-amber-400"
      }
      data-testid="engine-readiness"
      data-readiness={readiness}
    >
      {missing ? (
        <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
      ) : (
        <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
      )}
      <div className="min-w-0 flex-1">
        <span>
          {missing
            ? `${name} is not installed, so a bot on it cannot run.${blocking ? " Install it first:" : " Install it:"}`
            : `${name} is installed, but no sign-in was detected. You can still create the bot; sign in before its first turn:`}
        </span>
        {fix && <CommandChip command={fix} />}
      </div>
    </div>
  );
}
