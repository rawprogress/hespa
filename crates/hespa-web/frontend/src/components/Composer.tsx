import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowUp,
  Loader2,
  Paperclip,
  Pause,
  PauseCircle,
  Play,
  Repeat,
  Square,
  Target,
  X,
} from "lucide-react";
import { BackgroundTasksChip } from "@/components/BackgroundTasks";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  botEngineTag,
  buildAuthHeaders,
  fileKindBadge,
  formatBytes,
  formatCountdown,
  formatModelOption,
  gateLabel,
  modelsForEngine,
  parkStatusLine,
  shortEngine,
  uuidv4,
} from "@/lib/format";
import { HESPA_SLASH_COMMANDS, useHespa, type BuiltinSlashCommand } from "@/lib/store";
import { useCoarsePointer } from "@/lib/utils";
import { botEndpoint, endpointModelOptions } from "@/lib/endpoint";
import {
  type HistoryCursor,
  historyNext,
  historyPrev,
  loadHistory,
  recordPrompt,
} from "@/lib/promptHistory";
import type {
  Attachment,
  PendingAttachment,
  PermissionMode,
  ReasoningEffort,
} from "@/lib/types";
import { cn } from "@/lib/utils";
import { usePresence } from "@/lib/motion";

const MAX_UPLOAD_BYTES = 50 * 1024 * 1024;

/** Quiet ghost select in the composer footer (model, effort, permission mode). */
const COMPOSER_SELECT =
  "h-8 shrink-0 appearance-none rounded-md border border-transparent bg-transparent bg-[url('data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A//www.w3.org/2000/svg%22%20width%3D%2210%22%20height%3D%2210%22%20viewBox%3D%220%200%2016%2016%22%20fill%3D%22none%22%20stroke%3D%22%23888%22%20stroke-width%3D%221.8%22%3E%3Cpath%20d%3D%22M4%206.5%208%2010.5%2012%206.5%22/%3E%3C/svg%3E')] bg-[length:10px] bg-[right_7px_center] bg-no-repeat pl-2 pr-6 text-xs text-muted-foreground transition-colors duration-100 hover:bg-accent hover:text-foreground cursor-pointer disabled:opacity-50 sm:h-7";
const PASTE_COLLAPSE_MIN_LINES = 4;
const PASTE_COLLAPSE_MIN_CHARS = 300;

interface PastedTextBlock {
  id: number;
  token: string;
  text: string;
  lines: number;
  chars: number;
}

export function Composer({
  prefill,
  onPrefillConsumed,
}: {
  prefill: string | null;
  onPrefillConsumed: () => void;
}) {
  const {
    bots,
    engines,
    sessionsByBot,
    activeBotId,
    activeSessionId,
    activeRoomId,
    rooms,
    activeRemote,
    isStreaming,
    slashCommands,
    inboxMode,
    setInboxMode,
    goalsBySession,
    loopsBySession,
    contextRefItems,
    setContextRefItems,
    sendFrame,
    sendChatInput,
    interruptActive,
    updateActiveBot,
    showToast,
    endpointModels,
    requestEndpointModels,
  } = useHespa();

  const [text, setText] = useState("");
  // ArrowUp / ArrowDown prompt history (per thread, persisted locally).
  const historyCursorRef = useRef<HistoryCursor>(null);
  const historyKeyId = activeRoomId
    ? `room:${activeRoomId}`
    : activeRemote
      ? `remote:${activeRemote.hostName}:${activeRemote.sessionId ?? ""}`
      : activeSessionId;
  useEffect(() => {
    historyCursorRef.current = null;
  }, [historyKeyId]);
  const [attachments, setAttachments] = useState<PendingAttachment[]>([]);
  const [pastedBlocks, setPastedBlocks] = useState<PastedTextBlock[]>([]);
  const [previewPasteId, setPreviewPasteId] = useState<number | null>(null);
  const nextPasteIdRef = useRef(1);
  const [slashIdx, setSlashIdx] = useState(0);
  const [atRefIdx, setAtRefIdx] = useState(0);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const atRefTimerRef = useRef<number | null>(null);
  const previewUrlsRef = useRef<Set<string>>(new Set());

  const revokePreviewUrl = (url?: string) => {
    if (!url) return;
    if (previewUrlsRef.current.has(url)) {
      URL.revokeObjectURL(url);
      previewUrlsRef.current.delete(url);
    }
  };

  useEffect(() => {
    const urls = previewUrlsRef.current;
    return () => {
      for (const u of urls) URL.revokeObjectURL(u);
      urls.clear();
    };
  }, []);

  const activeRoom = activeRoomId ? rooms.find((r) => r.id === activeRoomId) || null : null;
  const activeBot = !activeRoom && !activeRemote ? bots.find((b) => b.id === activeBotId) || null : null;
  const activeEndpoint = botEndpoint(activeBot);
  const activeEndpointUrl = activeEndpoint?.baseUrl || "";
  const activeBotModels = useMemo(
    () =>
      !activeBot
        ? []
        : activeEndpointUrl
          ? endpointModelOptions(endpointModels, activeEndpointUrl)
          : modelsForEngine(engines, activeBot.engine),
    [engines, activeBot, activeEndpointUrl, endpointModels]
  );
  // Endpoint bots switch between the endpoint's own models (fetched with the bot's key).
  const activeBotIdForModels = activeBot?.id || null;
  useEffect(() => {
    if (activeBotIdForModels && activeEndpointUrl && endpointModels.baseUrl !== activeEndpointUrl) {
      requestEndpointModels({ baseUrl: activeEndpointUrl, botId: activeBotIdForModels });
    }
    // Refetch only when the active endpoint changes; the list itself is cached by the daemon.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- deliberately keyed on the endpoint
  }, [activeBotIdForModels, activeEndpointUrl]);
  const activeSession =
    activeBot && activeSessionId
      ? (sessionsByBot[activeBot.id] || []).find((s) => s.id === activeSessionId) || null
      : null;

  const hasTarget = Boolean(activeSessionId || activeRemote || activeRoom);
  const isLocalRunning = activeSession?.status === "running";
  const isRemoteRunning = Boolean(
    activeRemote?.sessionId && (activeRemote.status === "running" || isStreaming)
  );
  const isRunning = isLocalRunning || isRemoteRunning;
  const stop = usePresence(isRunning, 150);

  const activeGoal =
    activeSessionId && !activeRoom && !activeRemote ? goalsBySession[activeSessionId] || null : null;
  const showGoal = activeGoal && (activeGoal.status === "active" || activeGoal.status === "paused");

  const activeLoop =
    activeSessionId && !activeRoom && !activeRemote ? loopsBySession[activeSessionId] || null : null;
  const showLoop = activeLoop && (activeLoop.status === "active" || activeLoop.status === "paused");
  const activePark = !activeRoom && !activeRemote ? activeSession?.parked || null : null;
  const goalGates = activeGoal
    ? [
        ...activeGoal.quality_gates.map((cmd) => ({ cmd, stage: "turn" as const })),
        ...(activeGoal.staged_gates || []).filter(
          (g) => !activeGoal.quality_gates.includes(g.cmd)
        ),
      ]
    : [];
  const finalGateCount = goalGates.filter((g) => g.stage === "final").length;

  useEffect(() => {
    if (!showLoop || activeLoop?.status !== "active") return;
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [showLoop, activeLoop?.status]);

  useEffect(() => {
    if (prefill !== null) {
      setText(prefill);
      onPrefillConsumed();
      window.setTimeout(() => textareaRef.current?.focus(), 0);
    }
  }, [prefill, onPrefillConsumed]);

  // Auto-resize textarea
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    // Measure at `auto`, then animate from the old height to the new one (see
    // `.hespa-autogrow`), so the composer grows and shrinks smoothly.
    const prev = el.style.height;
    el.style.transition = "none";
    el.style.height = "auto";
    const next = `${Math.min(el.scrollHeight, 132)}px`;
    el.style.height = prev;
    void el.offsetHeight;
    el.style.transition = "";
    el.style.height = next;
  }, [text]);

  // Slash popup matching
  const slashMatches = useMemo<BuiltinSlashCommand[]>(() => {
    if (!text.startsWith("/") || text.includes("\n") || text.includes(" ")) return [];
    const needle = text.slice(1).toLowerCase();
    const combined: BuiltinSlashCommand[] = [
      ...HESPA_SLASH_COMMANDS,
      ...slashCommands
        .filter((sc) => !HESPA_SLASH_COMMANDS.some((b) => b.name === `/${sc.name}`))
        .map((sc) => ({
          name: `/${sc.name}`,
          hint: sc.argument_hint || "",
          desc: sc.description || "Engine command",
          fromEngine: true,
        })),
    ];
    return combined
      .filter(
        (c) =>
          !needle ||
          c.name.slice(1).toLowerCase().includes(needle) ||
          c.desc.toLowerCase().includes(needle)
      )
      .slice(0, 10);
  }, [text, slashCommands]);

  // `@` ContextRef prefix detection
  const atTokenMatch = useMemo(() => {
    if (!activeSessionId || activeRoom || activeRemote) return null;
    const m = text.match(/(?:^|\s)(@[^\s]*)$/);
    return m ? m[1] : null;
  }, [text, activeSessionId, activeRoom, activeRemote]);

  useEffect(() => {
    if (atRefTimerRef.current) window.clearTimeout(atRefTimerRef.current);
    if (!atTokenMatch || !activeSessionId) {
      setContextRefItems([]);
      return;
    }
    atRefTimerRef.current = window.setTimeout(() => {
      sendFrame(
        {
          type: "complete_context_ref",
          session_id: activeSessionId,
          prefix: atTokenMatch,
        },
        { silent: true }
      );
    }, 90);
    return () => {
      if (atRefTimerRef.current) window.clearTimeout(atRefTimerRef.current);
    };
  }, [atTokenMatch, activeSessionId, sendFrame, setContextRefItems]);

  const showSlashPopup = slashMatches.length > 0;
  const showAtRefPopup = !showSlashPopup && Boolean(atTokenMatch) && contextRefItems.length > 0;

  const uploadFiles = async (fileList: FileList | File[]) => {
    if (!activeSessionId) {
      showToast("Select a local session to attach files", false);
      return;
    }
    const files = Array.from(fileList);
    for (const file of files) {
      if (file.size > MAX_UPLOAD_BYTES) {
        showToast(`${file.name} exceeds 50 MiB limit`, false);
        continue;
      }
      const id = uuidv4();
      const isImg = /^image\/(png|jpeg|webp|gif)$/.test(file.type);
      let previewUrl: string | undefined;
      if (isImg) {
        previewUrl = URL.createObjectURL(file);
        previewUrlsRef.current.add(previewUrl);
      }
      setAttachments((prev) => [
        ...prev,
        {
          id,
          name: file.name || "attachment",
          media_type: file.type || "application/octet-stream",
          size_bytes: file.size,
          kind: isImg ? "image" : "file",
          previewUrl,
          uploading: true,
        },
      ]);

      try {
        const res = await fetch("/upload", {
          method: "POST",
          credentials: "same-origin",
          headers: buildAuthHeaders({
            "Content-Type": file.type || "application/octet-stream",
            "X-Filename": encodeURIComponent(file.name || "attachment"),
          }),
          body: file,
        });
        if (!res.ok) {
          throw new Error(`Upload failed (${res.status})`);
        }
        const data = (await res.json()) as {
          path: string;
          filename?: string;
          media_type?: string;
          size_bytes?: number;
          kind?: "image" | "file";
        };
        setAttachments((prev) =>
          prev.map((a) =>
            a.id === id
              ? {
                  ...a,
                  path: data.path,
                  name: data.filename || a.name,
                  media_type: data.media_type || a.media_type,
                  size_bytes: data.size_bytes ?? a.size_bytes,
                  kind: data.kind || a.kind,
                  uploading: false,
                }
              : a
          )
        );
      } catch (err) {
        showToast(err instanceof Error ? err.message : "Upload failed", false);
        revokePreviewUrl(previewUrl);
        setAttachments((prev) => prev.filter((a) => a.id !== id));
      }
    }
  };

  const acceptSlash = (idx: number, runNow: boolean) => {
    const item = slashMatches[idx];
    if (!item) return;
    if (!item.hint && runNow) {
      setText("");
      sendChatInput(item.name, []);
    } else {
      setText(`${item.name} `);
      textareaRef.current?.focus();
    }
    setSlashIdx(0);
  };

  const acceptAtRef = (idx: number) => {
    const item = contextRefItems[idx];
    if (!item || !atTokenMatch) return;
    const replaced = text.slice(0, text.length - atTokenMatch.length) + item.token + " ";
    setText(replaced);
    setContextRefItems([]);
    setAtRefIdx(0);
    textareaRef.current?.focus();
  };

  const handleSend = () => {
    if (!hasTarget) return;
    if (attachments.some((a) => a.uploading)) {
      showToast("Wait for uploads to finish", false);
      return;
    }
    const readyAtts: Attachment[] = attachments
      .filter((a) => Boolean(a.path))
      .map((a) =>
        a.kind === "image"
          ? {
              kind: "image",
              path: a.path!,
              media_type: a.media_type,
              filename: a.name,
              size_bytes: a.size_bytes,
            }
          : {
              kind: "file",
              path: a.path!,
              filename: a.name,
              media_type: a.media_type,
              size_bytes: a.size_bytes,
            }
      );
    const expandedText = pastedBlocks.reduce(
      (acc, block) => (acc.includes(block.token) ? acc.split(block.token).join(block.text) : acc),
      text
    );
    if (!expandedText.trim() && readyAtts.length === 0) return;
    // Keep the draft (text, attachments, pasted blocks) when nothing was sent, e.g. while
    // the daemon connection is down, so the user can simply retry.
    if (!sendChatInput(expandedText, readyAtts)) return;
    if (historyKeyId && expandedText.trim()) recordPrompt(historyKeyId, expandedText);
    historyCursorRef.current = null;
    for (const att of attachments) revokePreviewUrl(att.previewUrl);
    setText("");
    setAttachments([]);
    setPastedBlocks([]);
    setPreviewPasteId(null);
    nextPasteIdRef.current = 1;
    setContextRefItems([]);
  };

  const touchInput = useCoarsePointer();

  const recallHistory = (dir: "prev" | "next"): boolean => {
    if (!historyKeyId) return false;
    const history = loadHistory(historyKeyId);
    const step =
      dir === "prev"
        ? historyPrev(history, historyCursorRef.current, text)
        : historyNext(history, historyCursorRef.current);
    if (!step) return false;
    historyCursorRef.current = step.cursor;
    setText(step.text);
    const el = textareaRef.current;
    window.requestAnimationFrame(() => {
      if (!el) return;
      const pos = dir === "prev" ? 0 : el.value.length;
      el.setSelectionRange(pos, pos);
    });
    return true;
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    // Prompt history: ArrowUp in an empty composer (or on the first line of a recalled
    // prompt) goes back; ArrowDown walks forward and finally restores the draft.
    if (
      (e.key === "ArrowUp" || e.key === "ArrowDown") &&
      !e.shiftKey &&
      !e.altKey &&
      !e.metaKey &&
      !e.ctrlKey &&
      !e.nativeEvent.isComposing
    ) {
      const el = textareaRef.current;
      const walking = historyCursorRef.current !== null;
      const caret = el ? el.selectionStart : 0;
      const onFirstLine = !text.slice(0, caret).includes("\n");
      const onLastLine = !text.slice(el ? el.selectionEnd : text.length).includes("\n");
      if (e.key === "ArrowUp" && (text.length === 0 || (walking && onFirstLine))) {
        if (recallHistory("prev")) {
          e.preventDefault();
          return;
        }
        if (walking) {
          e.preventDefault();
          return;
        }
      }
      if (e.key === "ArrowDown" && walking && onLastLine) {
        if (recallHistory("next")) {
          e.preventDefault();
          return;
        }
      }
    }

    if (showAtRefPopup) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setAtRefIdx((i) => (i + 1) % contextRefItems.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setAtRefIdx((i) => (i - 1 + contextRefItems.length) % contextRefItems.length);
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        acceptAtRef(atRefIdx);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setContextRefItems([]);
        return;
      }
    }

    if (showSlashPopup) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setSlashIdx((i) => (i + 1) % slashMatches.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setSlashIdx((i) => (i - 1 + slashMatches.length) % slashMatches.length);
        return;
      }
      if (e.key === "Tab") {
        e.preventDefault();
        acceptSlash(slashIdx, false);
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        acceptSlash(slashIdx, true);
        return;
      }
    }

    if (e.key === "Backspace" && pastedBlocks.length > 0) {
      const el = textareaRef.current;
      if (el && el.selectionStart === el.selectionEnd) {
        const pos = el.selectionStart;
        const prefix = text.slice(0, pos);
        const hit = pastedBlocks.find((b) => prefix.endsWith(b.token));
        if (hit) {
          e.preventDefault();
          const nextStart = pos - hit.token.length;
          const nextText = text.slice(0, nextStart) + text.slice(pos);
          setText(nextText);
          setPastedBlocks((prev) => prev.filter((b) => b.id !== hit.id));
          if (previewPasteId === hit.id) setPreviewPasteId(null);
          window.requestAnimationFrame(() => {
            el.setSelectionRange(nextStart, nextStart);
          });
          return;
        }
      }
    }

    // On touch keyboards Enter inserts a newline; the Send button sends.
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing && !touchInput) {
      e.preventDefault();
      handleSend();
    } else if (e.key === "Escape" && isRunning) {
      e.preventDefault();
      interruptActive();
    }
  };

  const handlePaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const files: File[] = [];
    if (e.clipboardData?.files?.length) {
      for (const f of Array.from(e.clipboardData.files)) files.push(f);
    }
    if (files.length) {
      e.preventDefault();
      void uploadFiles(files);
      return;
    }

    const rawText = e.clipboardData?.getData("text/plain");
    if (!rawText) return;
    const normalized = rawText.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
    const lines = Math.max(1, normalized.split("\n").length);
    const chars = normalized.length;
    if (lines >= PASTE_COLLAPSE_MIN_LINES || chars >= PASTE_COLLAPSE_MIN_CHARS) {
      e.preventDefault();
      const id = nextPasteIdRef.current;
      nextPasteIdRef.current += 1;
      const token =
        lines > 1
          ? `[Pasted text #${id} +${lines} lines]`
          : `[Pasted text #${id} · ${chars} chars]`;
      setPastedBlocks((prev) => [...prev, { id, token, text: normalized, lines, chars }]);

      const el = textareaRef.current;
      const start = el ? el.selectionStart : text.length;
      const end = el ? el.selectionEnd : text.length;
      const nextText = text.slice(0, start) + token + text.slice(end);
      setText(nextText);
      const nextPos = start + token.length;
      window.requestAnimationFrame(() => {
        if (textareaRef.current) {
          textareaRef.current.focus();
          textareaRef.current.setSelectionRange(nextPos, nextPos);
        }
      });
    }
  };

  const isReady = hasTarget && (text.trim().length > 0 || attachments.some((a) => !a.uploading));
  const placeholder = activeRoom
    ? `Message #${activeRoom.name} (@bot to mention)…`
    : activeRemote
      ? `Message ${activeRemote.hostName}/${activeRemote.botName}…`
      : activeBot
        ? `Message ${activeBot.name} or type / for commands…`
        : "Select a thread…";
  const activeEngineBadge = activeBot ? botEngineTag(activeBot) : shortEngine("claude_code");

  return (
    <div className="shrink-0 bg-background pb-[max(0.75rem,env(safe-area-inset-bottom))] pl-[max(0.75rem,env(safe-area-inset-left))] pr-[max(0.75rem,env(safe-area-inset-right))] pt-1 sm:px-8 sm:pb-3">
      <div className="relative mx-auto w-full max-w-[776px] space-y-2">
        {/* Live Goal & Loop Dock */}
        {(showGoal || showLoop || activePark) && activeSessionId && (
          <div className="flex flex-col gap-1.5">
            {activePark && (
              <div className="flex flex-wrap items-center gap-2 rounded-xl border border-border bg-card px-3 py-2 text-sm shadow-xs">
                <Badge variant="warning">
                  <PauseCircle className="h-3 w-3" />
                  Waiting
                </Badge>
                <span className="font-medium text-foreground">{parkStatusLine(activePark)}</span>
                <span className="truncate text-muted-foreground">
                  {activePark.reason} · continues automatically
                </span>
              </div>
            )}
            {showGoal && activeGoal && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border bg-card px-3 py-2 text-sm shadow-xs">
                <div className="flex min-w-0 items-center gap-2">
                  <Badge variant={activeGoal.status === "paused" ? "warning" : "info"}>
                    <Target className="h-3 w-3" />
                    Goal {activeGoal.turns_used}/{activeGoal.max_turns}
                  </Badge>
                  <span className="truncate font-medium text-foreground">
                    {activeGoal.objective}
                  </span>
                  {goalGates.length > 0 && (
                    <span
                      className="hidden font-mono text-2xs text-muted-foreground sm:inline"
                      title={goalGates.map(gateLabel).join("\n")}
                    >
                      · {goalGates.length} gates
                      {finalGateCount > 0 ? ` (${finalGateCount} final)` : ""}
                    </span>
                  )}
                </div>
                <div className="flex items-center gap-1">
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() =>
                      sendFrame({
                        type: "goal_action",
                        session_id: activeSessionId,
                        action: { kind: activeGoal.status === "paused" ? "resume" : "pause" },
                      })
                    }
                  >
                    {activeGoal.status === "paused" ? (
                      <Play className="h-3 w-3" />
                    ) : (
                      <Pause className="h-3 w-3" />
                    )}
                    {activeGoal.status === "paused" ? "Resume" : "Pause"}
                  </Button>
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() =>
                      sendFrame({
                        type: "goal_action",
                        session_id: activeSessionId,
                        action: { kind: "clear" },
                      })
                    }
                  >
                    Clear
                  </Button>
                </div>
              </div>
            )}

            {showLoop && activeLoop && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border bg-card px-3 py-2 text-sm shadow-xs">
                <div className="flex min-w-0 items-center gap-2">
                  <Badge variant={activeLoop.status === "paused" ? "warning" : "secondary"}>
                    <Repeat className="h-3 w-3" />
                    Loop {activeLoop.ticks_fired}/{activeLoop.max_ticks || "∞"}
                  </Badge>
                  <span className="truncate text-foreground">{activeLoop.prompt}</span>
                  <span className="font-mono text-2xs text-muted-foreground tabular-nums">
                    {activeLoop.status === "paused"
                      ? "paused"
                      : `in ${formatCountdown((new Date(activeLoop.next_run_at).getTime() - nowMs) / 1000)}`}
                  </span>
                </div>
                <div className="flex items-center gap-1">
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() =>
                      sendFrame({
                        type: "loop_action",
                        session_id: activeSessionId,
                        action: activeLoop.status === "paused" ? "resume" : "pause",
                      })
                    }
                  >
                    {activeLoop.status === "paused" ? "Resume" : "Pause"}
                  </Button>
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() =>
                      sendFrame({
                        type: "loop_action",
                        session_id: activeSessionId,
                        action: "stop",
                      })
                    }
                  >
                    Stop
                  </Button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* Slash Autocomplete Popup */}
        {showSlashPopup && (
          <div className="hespa-menu absolute bottom-full left-0 right-0 z-30 mb-2 overflow-hidden rounded-xl border border-border bg-popover shadow-lg" data-state="open" style={{ transformOrigin: "bottom center" }}>
            <div className="flex items-center justify-between border-b border-border px-3 py-2 text-2xs font-medium text-subtle-foreground">
              <span>Commands</span>
              <span className="font-mono">{slashMatches.length}</span>
            </div>
            <div className="max-h-64 overflow-y-auto p-1">
              {slashMatches.map((cmd, idx) => (
                <button
                  key={cmd.name}
                  type="button"
                  onClick={() => acceptSlash(idx, true)}
                  className={cn(
                    "flex min-h-10 w-full items-center justify-between gap-2 rounded-md px-2.5 text-left text-sm cursor-pointer sm:min-h-8",
                    idx === slashIdx ? "bg-accent text-accent-foreground" : "hover:bg-accent/60"
                  )}
                >
                  <span className="flex min-w-0 items-baseline gap-2">
                    <span className="font-mono text-xs font-medium text-foreground">{cmd.name}</span>
                    {cmd.hint && (
                      <span className="hidden font-mono text-2xs text-muted-foreground sm:inline">
                        {cmd.hint}
                      </span>
                    )}
                    <span className="truncate text-muted-foreground">{cmd.desc}</span>
                  </span>
                  {cmd.fromEngine && <Badge variant="warning">{activeEngineBadge}</Badge>}
                </button>
              ))}
            </div>
          </div>
        )}

        {/* @-ContextRef Popup */}
        {showAtRefPopup && (
          <div className="hespa-menu absolute bottom-full left-0 right-0 z-30 mb-2 overflow-hidden rounded-xl border border-border bg-popover shadow-lg" data-state="open" style={{ transformOrigin: "bottom center" }}>
            <div className="flex items-center justify-between border-b border-border px-3 py-2 text-2xs font-medium text-subtle-foreground">
              <span>Context References</span>
              <span className="font-mono">{contextRefItems.length}</span>
            </div>
            <div className="max-h-60 overflow-y-auto p-1">
              {contextRefItems.map((item, idx) => (
                <button
                  key={item.token}
                  type="button"
                  onClick={() => acceptAtRef(idx)}
                  className={cn(
                    "flex min-h-10 w-full items-center justify-between gap-2 rounded-md px-2.5 text-left text-sm cursor-pointer sm:min-h-8",
                    idx === atRefIdx ? "bg-accent text-accent-foreground" : "hover:bg-accent/60"
                  )}
                >
                  <span className="flex min-w-0 items-baseline gap-2">
                    <span className="font-mono text-xs font-medium text-foreground">{item.token}</span>
                    <span className="truncate text-muted-foreground">{item.label}</span>
                  </span>
                  <Badge variant="outline">{item.kind}</Badge>
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Main Composer Box */}
        <div
          onDragOver={(e) => {
            if (e.dataTransfer.types.includes("Files")) e.preventDefault();
          }}
          onDrop={(e) => {
            if (e.dataTransfer.files?.length) {
              e.preventDefault();
              void uploadFiles(e.dataTransfer.files);
            }
          }}
          className="rounded-2xl border border-input bg-card p-2 shadow-sm transition-[border-color,box-shadow] duration-150 focus-within:border-ring/60 focus-within:shadow-md"
        >
          {/* Pending Attachment & Pasted Text Tray */}
          {(attachments.length > 0 || pastedBlocks.length > 0) && (
            <div className="mb-2 space-y-2 border-b border-border pb-2">
              <div className="flex flex-wrap gap-2">
                {pastedBlocks.map((block) => (
                  <div
                    key={block.id}
                    className="flex items-center gap-1.5 rounded-lg border border-border bg-background px-2 py-1 text-xs"
                  >
                    <button
                      type="button"
                      onClick={() =>
                        setPreviewPasteId((cur) => (cur === block.id ? null : block.id))
                      }
                      className="flex items-center gap-1.5 text-left cursor-pointer"
                      data-tip="Click to preview pasted text"
                    >
                      <Badge variant="info" className="text-2xs">
                        PASTE #{block.id}
                      </Badge>
                      <span className="font-mono text-2xs text-foreground">
                        {block.lines > 1 ? `+${block.lines} lines` : `${block.chars} chars`}
                      </span>
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setPastedBlocks((prev) => prev.filter((b) => b.id !== block.id));
                        setText((prev) => prev.split(block.token).join(""));
                        if (previewPasteId === block.id) setPreviewPasteId(null);
                      }}
                      className="rounded p-0.5 text-muted-foreground hover:bg-destructive/15 hover:text-destructive cursor-pointer"
                      aria-label={`Remove pasted text #${block.id}`}
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </div>
                ))}
                {attachments.map((att) => (
                <div
                  key={att.id}
                  className={cn(
                    "hespa-pop flex items-center gap-2 rounded-lg border border-border bg-background px-2 py-1 text-xs",
                    att.uploading && "opacity-70 border-dashed"
                  )}
                >
                  {att.previewUrl ? (
                    <img
                      src={att.previewUrl}
                      alt={att.name}
                      className="h-7 w-7 rounded object-cover"
                    />
                  ) : (
                    <Badge variant="info" className="text-2xs">
                      {fileKindBadge(att.name, att.media_type)}
                    </Badge>
                  )}
                  <div className="max-w-[140px]">
                    <div className="truncate text-2xs font-medium text-foreground">
                      {att.name}
                    </div>
                    <div className="font-mono text-2xs text-muted-foreground">
                      {att.uploading ? "uploading…" : formatBytes(att.size_bytes)}
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      revokePreviewUrl(att.previewUrl);
                      setAttachments((p) => p.filter((x) => x.id !== att.id));
                    }}
                    className="rounded p-1 text-muted-foreground hover:bg-destructive/15 hover:text-destructive cursor-pointer"
                    aria-label="Remove attachment"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              ))}
              </div>
              {previewPasteId !== null &&
                (() => {
                  const active = pastedBlocks.find((b) => b.id === previewPasteId);
                  if (!active) return null;
                  return (
                    <pre className="max-h-36 overflow-auto rounded-md border border-border bg-background p-2 font-mono text-2xs whitespace-pre-wrap break-words text-muted-foreground">
                      {active.text}
                    </pre>
                  );
                })()}
            </div>
          )}

          <textarea
            ref={textareaRef}
            rows={1}
            value={text}
            disabled={!hasTarget}
            onChange={(e) => {
              const nextVal = e.target.value;
              historyCursorRef.current = null;
              setText(nextVal);
              setPastedBlocks((prev) => {
                if (prev.length === 0) return prev;
                const kept = prev.filter((b) => nextVal.includes(b.token));
                return kept.length === prev.length ? prev : kept;
              });
              setSlashIdx(0);
              setAtRefIdx(0);
            }}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
            placeholder={touchInput && activeBot && !activeRoom && !activeRemote ? `Message ${activeBot.name}…` : placeholder}
            aria-label={placeholder}
            enterKeyHint={touchInput ? "enter" : "send"}
            autoCapitalize="sentences"
            className="hespa-autogrow block max-h-[180px] min-h-[28px] w-full resize-none bg-transparent px-2 pb-1 pt-1.5 text-base text-foreground placeholder:text-subtle-foreground focus:outline-none focus-visible:outline-none disabled:opacity-50"
          />

          {/* Single-row footer bar — never wraps Send onto a second row */}
          <div className="mt-1.5 flex items-center justify-between gap-2">
            <div className="no-scrollbar flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto pr-4 [mask-image:linear-gradient(to_right,black_calc(100%-1.5rem),transparent)] sm:pr-0 sm:[mask-image:none]">
              <input
                ref={fileInputRef}
                type="file"
                multiple
                hidden
                onChange={(e) => {
                  if (e.target.files?.length) {
                    void uploadFiles(e.target.files);
                    e.target.value = "";
                  }
                }}
              />
              <Button
                variant="ghost"
                size="icon"
                disabled={!activeSessionId}
                onClick={() => fileInputRef.current?.click()}
                data-tip="Attach files, images or audio (audio is transcribed; or drag & drop / paste)"
                aria-label="Attach files"
                className="h-9 w-9 shrink-0 sm:h-7 sm:w-7"
              >
                <Paperclip className="h-4 w-4" />
              </Button>

              {activeBot && (
                <>
                  <select
                    aria-label="Model"
                    value={activeBot.model || ""}
                    onChange={(e) => {
                      const nextId = e.target.value || null;
                      const found = nextId ? activeBotModels.find((m) => m.id === nextId) : null;
                      const label = found ? formatModelOption(found) : nextId || "default";
                      updateActiveBot({ model: nextId }, `Model → ${label}`);
                    }}
                    className={cn(COMPOSER_SELECT, "max-w-[150px] truncate sm:max-w-[220px]")}
                  >
                    <option value="">Default model</option>
                    {activeBotModels.map((m) => (
                      <option key={m.id} value={m.id}>
                        {formatModelOption(m)}
                      </option>
                    ))}
                    {activeBot.model &&
                      !activeBotModels.some((m) => m.id === activeBot.model) && (
                        <option value={activeBot.model}>{activeBot.model}</option>
                      )}
                  </select>

                  <select
                    aria-label="Reasoning effort"
                    value={activeBot.effort || "default"}
                    onChange={(e) =>
                      updateActiveBot(
                        { effort: e.target.value as ReasoningEffort },
                        `Effort → ${e.target.value}`
                      )
                    }
                    className={COMPOSER_SELECT}
                  >
                    <option value="default">Effort: default</option>
                    <option value="low">Effort: low</option>
                    <option value="medium">Effort: medium</option>
                    <option value="high">Effort: high</option>
                    <option value="xhigh">Effort: extra high</option>
                    <option value="max">Effort: max</option>
                  </select>

                  <select
                    aria-label="Permission mode"
                    value={activeBot.permissions || "bypassPermissions"}
                    onChange={(e) =>
                      updateActiveBot(
                        { permissions: e.target.value as PermissionMode },
                        `Mode → ${e.target.value}`
                      )
                    }
                    className={COMPOSER_SELECT}
                  >
                    <option value="bypassPermissions">Bypass permissions</option>
                    <option value="acceptEdits">Accept edits</option>
                    <option value="plan">Plan mode</option>
                    <option value="manual">Ask first</option>
                    <option value="dontAsk">Don’t ask</option>
                    <option value="auto">Auto mode</option>
                  </select>
                </>
              )}

              {isLocalRunning && (
                <button
                  type="button"
                  onClick={() => setInboxMode(inboxMode === "queue" ? "steer" : "queue")}
                  data-tip="Delivery mode while bot is running"
                  className={cn(
                    "h-8 shrink-0 rounded-md px-2 text-xs capitalize cursor-pointer transition-colors sm:h-7",
                    inboxMode === "steer"
                      ? "bg-warning-soft text-warning"
                      : "text-muted-foreground hover:bg-accent hover:text-foreground"
                  )}
                >
                  {inboxMode === "steer" ? "Steer" : "Queue"}
                </button>
              )}
            </div>

            <div className="flex shrink-0 items-center gap-1.5">
              {!activeRoom && <BackgroundTasksChip />}
              {stop.mounted && (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={interruptActive}
                  data-tip="Stop the running turn"
                  data-tip-kbd="Esc"
                  data-state={stop.state}
                  inert={stop.state === "closed" || undefined}
                  className="hespa-swap h-9 rounded-full sm:h-8"
                >
                  <Square className="h-3 w-3 fill-current" />
                  Stop
                </Button>
              )}
              <Button
                variant={isReady ? "default" : "secondary"}
                size="icon"
                disabled={!hasTarget || attachments.some((a) => a.uploading)}
                onClick={handleSend}
                aria-label="Send"
                data-tip="Send"
                data-tip-kbd="Enter"
                className={cn("h-9 w-9 rounded-full sm:h-8 sm:w-8", !isReady && "text-subtle-foreground shadow-none")}
              >
                {attachments.some((a) => a.uploading) ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  // Re-keyed when the button turns ready, so the arrow pops in.
                  <ArrowUp key={isReady ? "ready" : "idle"} className={cn("h-4 w-4", isReady && "hespa-pop")} strokeWidth={2.25} />
                )}
              </Button>
            </div>
          </div>
        </div>

        {/* Quiet desktop-only shortcut row */}
        <div className="hidden h-4 items-center justify-center gap-3 px-1 text-2xs text-subtle-foreground sm:flex">
          <span>
            <kbd className="font-medium text-muted-foreground">/</kbd> commands
          </span>
          <span>
            <kbd className="font-medium text-muted-foreground">@</kbd> files and context
          </span>
          <span>
            <kbd className="font-medium text-muted-foreground">Shift Enter</kbd> new line
          </span>
        </div>
      </div>
    </div>
  );
}
