import React, { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronRight,
  Cpu,
  Dna,
  GitBranch,
  Layers,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  Sparkles,
  Trash2,
  Trophy,
  Wrench,
  X,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/controls";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input, NativeSelect, Textarea } from "@/components/ui/input";
import { formatDateTime, formatDuration } from "@/lib/format";
import { useHespa } from "@/lib/store";
import type {
  EvolutionArtifactKind,
  EvolutionCampaignStatus,
  EvolutionCandidate,
  EvolutionCandidateStatus,
  EvolutionVariant,
  EvolutionVariantStatus,
  FrictionKind,
  ParetoStatus,
} from "@/lib/types";
import { cn } from "@/lib/utils";

function artifactBadgeVariant(kind: EvolutionArtifactKind): "info" | "secondary" | "outline" {
  if (kind === "skill") return "info";
  if (kind === "context_delta") return "secondary";
  return "outline";
}

function candidateStatusVariant(
  status: EvolutionCandidateStatus
): "success" | "info" | "warning" | "secondary" | "destructive" {
  switch (status) {
    case "active":
      return "success";
    case "verified":
      return "info";
    case "candidate":
      return "warning";
    case "rejected":
      return "destructive";
    case "retired":
    default:
      return "secondary";
  }
}

function paretoBadgeProps(
  status: ParetoStatus
): { label: string; variant: "success" | "warning" | "destructive" | "outline" } {
  switch (status) {
    case "frontier":
      return { label: "FRONTIER", variant: "success" };
    case "dominated":
      return { label: "DOMINATED", variant: "warning" };
    case "regressed":
      return { label: "REGRESSED", variant: "destructive" };
    case "unmeasured":
    default:
      return { label: "UNMEASURED", variant: "outline" };
  }
}

function campaignStatusVariant(
  status: EvolutionCampaignStatus
): "info" | "success" | "warning" | "secondary" {
  switch (status) {
    case "running":
      return "info";
    case "completed":
      return "success";
    case "paused":
      return "warning";
    case "idle":
    default:
      return "secondary";
  }
}

function variantStatusBadge(
  status: EvolutionVariantStatus
): { label: string; variant: "success" | "destructive" | "warning" | "info" | "secondary" } {
  switch (status) {
    case "passed":
      return { label: "PASS", variant: "success" };
    case "promoted":
      return { label: "PASS · PROMOTED", variant: "success" };
    case "failed":
      return { label: "FAIL", variant: "destructive" };
    case "rejected_reward_hack":
      return { label: "REWARD HACK", variant: "destructive" };
    case "discarded":
      return { label: "DISCARDED", variant: "secondary" };
    case "running":
      return { label: "RUNNING", variant: "info" };
    case "pending":
    default:
      return { label: "PENDING", variant: "warning" };
  }
}

function frictionKindLabel(kind: FrictionKind): string {
  switch (kind) {
    case "tool_error_recovery":
      return "tool_error_recovery";
    case "gate_failure_recovery":
      return "gate_failure_recovery";
    case "repeated_tool_error":
      return "repeated_tool_error";
    case "user_correction":
      return "user_correction";
    default:
      return kind;
  }
}

function CandidateCard({
  candidate,
  botName,
  onPromote,
  onReject,
  onRollback,
}: {
  candidate: EvolutionCandidate;
  botName: string;
  onPromote: (id: string) => void;
  onReject: (id: string) => void;
  onRollback: (id: string) => void;
}) {
  const [previewOpen, setPreviewOpen] = useState(false);
  const pareto = paretoBadgeProps(candidate.pareto_status);
  const measuredTurns = candidate.clean_turns + candidate.error_turns;
  const cleanPct =
    measuredTurns > 0 ? Math.round((candidate.clean_turns / measuredTurns) * 100) : null;
  const canReview = candidate.status === "candidate" || candidate.status === "verified";
  const canRollback = candidate.status === "active";

  return (
    <div className="rounded-lg border border-border bg-background/60 p-3.5 space-y-2.5">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-[13px] font-semibold text-foreground">{candidate.title}</span>
            <Badge variant={artifactBadgeVariant(candidate.artifact_kind)}>
              {candidate.artifact_kind}
            </Badge>
            <Badge variant={candidateStatusVariant(candidate.status)}>{candidate.status}</Badge>
            <Badge variant={pareto.variant}>
              {candidate.pareto_status === "frontier" && <Trophy className="h-2.5 w-2.5" />}
              {pareto.label}
            </Badge>
            {botName && (
              <Badge variant="outline" className="text-[10px]">
                {botName}
              </Badge>
            )}
          </div>
          {candidate.hypothesis && (
            <p className="text-xs leading-relaxed text-foreground/90">{candidate.hypothesis}</p>
          )}
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {canReview && (
            <>
              <Button
                type="button"
                variant="success"
                size="xs"
                onClick={() => onPromote(candidate.id)}
              >
                <Check className="h-3 w-3" />
                Approve / Promote
              </Button>
              <Button
                type="button"
                variant="destructive"
                size="xs"
                onClick={() => onReject(candidate.id)}
              >
                <X className="h-3 w-3" />
                Reject
              </Button>
            </>
          )}
          {canRollback && (
            <Button
              type="button"
              variant="outline"
              size="xs"
              onClick={() => onRollback(candidate.id)}
            >
              <RotateCcw className="h-3 w-3" />
              Rollback
            </Button>
          )}
        </div>
      </div>

      {candidate.evidence_summary && (
        <div className="rounded-md border border-border/70 bg-muted/30 px-2.5 py-1.5 text-[11.5px] text-muted-foreground">
          <span className="font-medium text-foreground/80">Trace evidence: </span>
          {candidate.evidence_summary}
        </div>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
        <div className="flex flex-wrap items-center gap-3 font-mono tabular-nums">
          <span>uses: {candidate.uses}</span>
          <span>
            clean: {cleanPct !== null ? `${cleanPct}%` : "—"}
            {measuredTurns > 0 ? ` (${candidate.clean_turns}/${measuredTurns})` : ""}
          </span>
          {candidate.avg_retries > 0 && (
            <span>avg retries: {candidate.avg_retries.toFixed(2)}</span>
          )}
          <span>{formatDateTime(candidate.updated_at)}</span>
        </div>

        <button
          type="button"
          onClick={() => setPreviewOpen((o) => !o)}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer"
        >
          <ChevronRight
            className={cn("h-3 w-3 transition-transform", previewOpen && "rotate-90")}
          />
          {previewOpen ? "Hide content" : "Preview content"}
        </button>
      </div>

      {previewOpen && (
        <pre className="max-h-60 overflow-auto rounded-md border border-border bg-card p-2.5 font-mono text-[11.5px] leading-relaxed text-foreground/90 whitespace-pre-wrap break-words">
          {candidate.content || "(empty)"}
        </pre>
      )}
    </div>
  );
}

function VariantRow({
  variant,
  onDiscard,
}: {
  variant: EvolutionVariant;
  onDiscard: (id: string) => void;
}) {
  const [outputOpen, setOutputOpen] = useState(false);
  const badge = variantStatusBadge(variant.status);

  return (
    <div className="rounded-md border border-border/80 bg-card/80 p-2.5 space-y-1.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <Badge variant="outline" className="font-mono text-[10.5px]">
            gen {variant.generation}
          </Badge>
          <span className="inline-flex items-center gap-1 truncate font-mono text-[11.5px] font-medium text-foreground">
            <GitBranch className="h-3 w-3 shrink-0 text-muted-foreground" />
            {variant.branch_name}
          </span>
          <Badge variant={badge.variant}>
            {variant.status === "rejected_reward_hack" && (
              <ShieldAlert className="h-2.5 w-2.5" />
            )}
            {badge.label}
          </Badge>
          {variant.pareto_frontier && (
            <Badge variant="success">
              <Trophy className="h-2.5 w-2.5" />
              FRONTIER
            </Badge>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <div className="flex items-center gap-2.5 font-mono text-[11px] text-muted-foreground tabular-nums">
            <span className="text-foreground font-medium">score {variant.score.toFixed(2)}</span>
            <span>{formatDuration(variant.duration_ms)}</span>
            <span title="Huxley-Gödel Machine Clade Metaproductivity">
              CMP {variant.cmp_score.toFixed(2)}
            </span>
          </div>
          {variant.status !== "discarded" && (
            <Button
              type="button"
              variant="ghost"
              size="xs"
              onClick={() => onDiscard(variant.id)}
              className="h-6 px-1.5 text-muted-foreground hover:text-destructive"
              title="Discard variant and prune worktree"
            >
              <Trash2 className="h-3 w-3" />
              Discard
            </Button>
          )}
        </div>
      </div>

      {variant.hypothesis && (
        <p className="text-xs text-foreground/90 leading-snug">{variant.hypothesis}</p>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
        <span className="min-w-0 flex-1 truncate font-mono">
          {variant.diff_summary || "No diff summary recorded"}
        </span>
        {variant.eval_output && (
          <button
            type="button"
            onClick={() => setOutputOpen((o) => !o)}
            className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 font-mono text-[10.5px] text-muted-foreground hover:bg-accent hover:text-foreground cursor-pointer"
          >
            <ChevronRight
              className={cn("h-3 w-3 transition-transform", outputOpen && "rotate-90")}
            />
            {outputOpen ? "Hide eval log" : "Eval log"}
          </button>
        )}
      </div>

      {outputOpen && variant.eval_output && (
        <pre className="max-h-48 overflow-auto rounded border border-border bg-background p-2 font-mono text-[11px] text-muted-foreground whitespace-pre-wrap break-words">
          {variant.eval_output}
        </pre>
      )}
    </div>
  );
}

export function EvolutionModal() {
  const {
    evolutionOpen,
    setEvolutionOpen,
    evolutionEpisodes,
    evolutionCandidates,
    evolutionCampaigns,
    evolutionVariants,
    evolutionSummary,
    refreshEvolution,
    autoConfirmMemory,
    autoConfirmEvolution,
    setAutoConfirm,
    bots,
    activeBotId,
    sendFrame,
    showToast,
    confirmAction,
  } = useHespa();

  const [tab, setTab] = useState("skills");
  const [newCampaignOpen, setNewCampaignOpen] = useState(false);

  // New Campaign form state
  const [campName, setCampName] = useState("");
  const [campBotId, setCampBotId] = useState("");
  const [campObjective, setCampObjective] = useState("");
  const [campEvalCmd, setCampEvalCmd] = useState("");
  const [campProtectedPaths, setCampProtectedPaths] = useState("");
  const [campMaxGenerations, setCampMaxGenerations] = useState("8");

  const activeBot = useMemo(
    () => bots.find((b) => b.id === activeBotId) || bots[0] || null,
    [bots, activeBotId]
  );

  const botNameById = useMemo(() => {
    const map: Record<string, string> = {};
    for (const b of bots) map[b.id] = b.name;
    return map;
  }, [bots]);

  const variantsByCampaign = useMemo(() => {
    const map: Record<string, EvolutionVariant[]> = {};
    for (const v of evolutionVariants) {
      if (!map[v.campaign_id]) map[v.campaign_id] = [];
      map[v.campaign_id].push(v);
    }
    for (const list of Object.values(map)) {
      list.sort((a, b) => b.generation - a.generation || b.created_at.localeCompare(a.created_at));
    }
    return map;
  }, [evolutionVariants]);

  useEffect(() => {
    if (evolutionOpen && !campBotId && activeBot) {
      setCampBotId(activeBot.id);
    }
  }, [evolutionOpen, campBotId, activeBot]);

  const handleMineFriction = () => {
    const sent = sendFrame({
      type: "mine_friction",
      bot_id: activeBotId || null,
    });
    if (sent) {
      showToast("Mining execution traces for friction episodes…", true);
    }
  };

  const handleEvolveBot = () => {
    if (!activeBot) {
      showToast("Create or select a bot first", false);
      return;
    }
    const sent = sendFrame({
      type: "evolve_bot",
      bot_id: activeBot.id,
    });
    if (sent) {
      showToast(`Running reflective evolution for ${activeBot.name}…`, true);
    }
  };

  const handlePromoteCandidate = (candidateId: string) => {
    sendFrame({ type: "promote_evolution_candidate", candidate_id: candidateId });
  };

  const handleRejectCandidate = (candidateId: string) => {
    sendFrame({ type: "reject_evolution_candidate", candidate_id: candidateId });
  };

  const handleRollbackCandidate = (candidateId: string) => {
    sendFrame({ type: "rollback_evolution_candidate", candidate_id: candidateId });
  };

  const handleCreateCampaign = (e: React.FormEvent) => {
    e.preventDefault();
    const targetBotId = campBotId || activeBot?.id;
    if (!targetBotId) {
      showToast("Select a bot for this evolution campaign", false);
      return;
    }
    if (!campName.trim() || !campObjective.trim() || !campEvalCmd.trim()) return;

    const protectedPaths = campProtectedPaths
      .split(",")
      .map((p) => p.trim())
      .filter(Boolean);
    const maxGenerations = Math.max(1, Number(campMaxGenerations) || 8);

    const sent = sendFrame({
      type: "create_evolution_campaign",
      spec: {
        name: campName.trim(),
        bot_id: targetBotId,
        objective: campObjective.trim(),
        eval_cmd: campEvalCmd.trim(),
        protected_paths: protectedPaths,
        max_generations: maxGenerations,
      },
    });
    if (sent) {
      setCampName("");
      setCampObjective("");
      setCampEvalCmd("");
      setCampProtectedPaths("");
      setCampMaxGenerations("8");
      setNewCampaignOpen(false);
      showToast("Code evolution campaign created", true);
    }
  };

  const handleStepCampaign = (campaignId: string, name: string) => {
    const sent = sendFrame({ type: "step_evolution_campaign", campaign_id: campaignId });
    if (sent) {
      showToast(`Running next generation step for "${name}"…`, true);
    }
  };

  const handleDeleteCampaign = (campaignId: string, name: string) => {
    confirmAction({
      title: `Delete Campaign "${name}"`,
      description: `Delete code evolution campaign "${name}" and remove its archived variants?`,
      confirmLabel: "Delete Campaign",
      destructive: true,
      onConfirm: () => {
        if (sendFrame({ type: "delete_evolution_campaign", campaign_id: campaignId })) {
          showToast(`Deleted campaign "${name}"`, true);
        }
      },
    });
  };

  const handleDiscardVariant = (variantId: string) => {
    sendFrame({ type: "discard_evolution_variant", variant_id: variantId });
  };

  return (
    <Dialog open={evolutionOpen} onOpenChange={setEvolutionOpen}>
      <DialogContent className="max-w-4xl gap-4">
        <DialogHeader>
          <div className="flex flex-wrap items-center justify-between gap-2 pr-6">
            <div className="space-y-0.5">
              <DialogTitle className="flex items-center gap-2">
                <Dna className="h-4 w-4 text-muted-foreground" />
                Hespa Evolution
              </DialogTitle>
              <DialogDescription>
                Recursive Self-Improvement · Layer A (ACE / GEPA Skills) &amp; Layer B (DGM / HGM
                Code Archive)
              </DialogDescription>
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              <Button
                type="button"
                variant={autoConfirmEvolution ? "success" : "outline"}
                size="sm"
                aria-pressed={autoConfirmEvolution}
                onClick={() => setAutoConfirm(autoConfirmMemory, !autoConfirmEvolution)}
                title="Automatically activate evolved skills, context deltas & memory facts — GEPA auto-rollback still protects against regressions"
              >
                <span
                  className={cn(
                    "h-1.5 w-1.5 rounded-full",
                    autoConfirmEvolution ? "bg-emerald-500" : "bg-muted-foreground/50"
                  )}
                />
                Auto-confirm: {autoConfirmEvolution ? "ON" : "OFF"}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={handleMineFriction}
                title="Deterministically mine session traces for friction episodes (0 LLM tokens)"
              >
                <Wrench className="h-3.5 w-3.5" />
                Mine Friction
              </Button>
              <Button
                type="button"
                variant="default"
                size="sm"
                disabled={!activeBot}
                onClick={handleEvolveBot}
                title={
                  activeBot
                    ? `Synthesize skill/context mutations for ${activeBot.name}`
                    : "Create a bot first"
                }
              >
                <Sparkles className="h-3.5 w-3.5" />
                Evolve Active Bot{activeBot ? ` (${activeBot.name})` : ""}
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="icon"
                onClick={() => refreshEvolution()}
                title="Refresh evolution state"
                aria-label="Refresh evolution state"
              >
                <RefreshCw className="h-3.5 w-3.5" />
              </Button>
            </div>
          </div>
        </DialogHeader>

        {/* Top Summary Bar */}
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
          <div className="rounded-lg border border-border bg-muted/25 px-3 py-2">
            <div className="text-[11px] font-medium text-muted-foreground">
              Open Friction Episodes
            </div>
            <div className="mt-0.5 font-mono text-lg font-semibold text-foreground tabular-nums">
              {evolutionSummary.open_episodes}
            </div>
          </div>
          <div className="rounded-lg border border-border bg-muted/25 px-3 py-2">
            <div className="text-[11px] font-medium text-muted-foreground">Pending Candidates</div>
            <div className="mt-0.5 font-mono text-lg font-semibold text-foreground tabular-nums">
              {evolutionSummary.pending_candidates}
            </div>
          </div>
          <div className="rounded-lg border border-border bg-muted/25 px-3 py-2">
            <div className="text-[11px] font-medium text-muted-foreground">
              Active Pareto Skills
            </div>
            <div className="mt-0.5 flex items-baseline gap-2">
              <span className="font-mono text-lg font-semibold text-foreground tabular-nums">
                {evolutionSummary.active_skills}
              </span>
              {evolutionSummary.retired_skills > 0 && (
                <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                  {evolutionSummary.retired_skills} retired
                </span>
              )}
            </div>
          </div>
          <div className="rounded-lg border border-border bg-muted/25 px-3 py-2">
            <div className="text-[11px] font-medium text-muted-foreground">
              Archive Campaigns &amp; Frontier
            </div>
            <div className="mt-0.5 flex items-baseline gap-2 font-mono tabular-nums">
              <span className="text-lg font-semibold text-foreground">
                {evolutionSummary.campaigns_count}
              </span>
              <span className="text-[11px] text-muted-foreground">
                {evolutionSummary.frontier_variants} frontier · {evolutionSummary.passed_variants}{" "}
                pass
              </span>
            </div>
          </div>
        </div>

        {/* 3 Main Tabs */}
        <Tabs value={tab} onValueChange={setTab} className="w-full">
          <TabsList className="w-full justify-start overflow-x-auto">
            <TabsTrigger value="skills">
              <Layers className="h-3.5 w-3.5" />
              Skills &amp; Context (ACE / GEPA)
              <span className="ml-0.5 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                {evolutionCandidates.length}
              </span>
            </TabsTrigger>
            <TabsTrigger value="archive">
              <Cpu className="h-3.5 w-3.5" />
              Code Archive (DGM / HGM)
              <span className="ml-0.5 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                {evolutionCampaigns.length}
              </span>
            </TabsTrigger>
            <TabsTrigger value="friction">
              <AlertTriangle className="h-3.5 w-3.5" />
              Friction Traces
              <span className="ml-0.5 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                {evolutionEpisodes.length}
              </span>
            </TabsTrigger>
          </TabsList>

          {/* Tab 1: Skills & Context (ACE / GEPA) */}
          <TabsContent value="skills" className="mt-3 space-y-2.5">
            {evolutionCandidates.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border bg-muted/15 px-4 py-8 text-center space-y-1.5">
                <div className="text-xs font-medium text-foreground">
                  No evolved skills or context deltas yet
                </div>
                <p className="text-xs text-muted-foreground">
                  Click <span className="font-medium text-foreground">Mine Friction</span> to scan
                  session traces (0 LLM tokens), then{" "}
                  <span className="font-medium text-foreground">Evolve Active Bot</span> to propose
                  atomic mutations.
                </p>
              </div>
            ) : (
              <div className="space-y-2.5 max-h-[50dvh] overflow-y-auto pr-1">
                {evolutionCandidates.map((cand) => (
                  <CandidateCard
                    key={cand.id}
                    candidate={cand}
                    botName={botNameById[cand.bot_id] || ""}
                    onPromote={handlePromoteCandidate}
                    onReject={handleRejectCandidate}
                    onRollback={handleRollbackCandidate}
                  />
                ))}
              </div>
            )}
          </TabsContent>

          {/* Tab 2: Code Archive (DGM / HGM) */}
          <TabsContent value="archive" className="mt-3 space-y-3">
            <div className="flex items-center justify-between gap-2">
              <div className="text-xs text-muted-foreground">
                Isolated Git-worktree mutations gated by an immutable{" "}
                <code className="font-mono">eval_cmd</code> and protected paths.
              </div>
              <Button
                type="button"
                variant={newCampaignOpen ? "secondary" : "outline"}
                size="xs"
                onClick={() => setNewCampaignOpen((o) => !o)}
              >
                <Plus className="h-3 w-3" />
                {newCampaignOpen ? "Close Form" : "New Campaign"}
              </Button>
            </div>

            {newCampaignOpen && (
              <form
                onSubmit={handleCreateCampaign}
                className="rounded-lg border border-border bg-muted/20 p-3.5 space-y-3"
              >
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="space-y-1">
                    <label className="text-xs font-medium">Campaign Name</label>
                    <Input
                      required
                      value={campName}
                      onChange={(e) => setCampName(e.target.value)}
                      placeholder="parser-throughput"
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs font-medium">Bot</label>
                    <NativeSelect
                      value={campBotId || activeBot?.id || ""}
                      onChange={(e) => setCampBotId(e.target.value)}
                    >
                      {bots.length === 0 && <option value="">No bots available</option>}
                      {bots.map((b) => (
                        <option key={b.id} value={b.id}>
                          {b.name}
                        </option>
                      ))}
                    </NativeSelect>
                  </div>
                </div>

                <div className="space-y-1">
                  <label className="text-xs font-medium">Objective</label>
                  <Textarea
                    required
                    rows={2}
                    value={campObjective}
                    onChange={(e) => setCampObjective(e.target.value)}
                    placeholder="Optimize hot path while keeping all existing unit tests green"
                  />
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <div className="space-y-1 sm:col-span-2">
                    <label className="text-xs font-medium">
                      Immutable Evaluator Command (<code className="font-mono">eval_cmd</code>)
                    </label>
                    <Input
                      required
                      value={campEvalCmd}
                      onChange={(e) => setCampEvalCmd(e.target.value)}
                      className="font-mono text-xs"
                      placeholder="cargo test --workspace"
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs font-medium">Max Generations</label>
                    <Input
                      type="number"
                      min={1}
                      max={100}
                      value={campMaxGenerations}
                      onChange={(e) => setCampMaxGenerations(e.target.value)}
                      className="font-mono text-xs"
                    />
                  </div>
                </div>

                <div className="space-y-1">
                  <label className="text-xs font-medium">
                    Protected Paths (comma-separated, anti-reward-hacking)
                  </label>
                  <Input
                    value={campProtectedPaths}
                    onChange={(e) => setCampProtectedPaths(e.target.value)}
                    className="font-mono text-xs"
                    placeholder="tests/, benches/, eval/"
                  />
                </div>

                <div className="flex justify-end gap-2">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() => setNewCampaignOpen(false)}
                  >
                    Cancel
                  </Button>
                  <Button type="submit" variant="default" size="sm" disabled={bots.length === 0}>
                    Create Campaign
                  </Button>
                </div>
              </form>
            )}

            {evolutionCampaigns.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border bg-muted/15 px-4 py-8 text-center space-y-1.5">
                <div className="text-xs font-medium text-foreground">
                  No code evolution campaigns yet
                </div>
                <p className="text-xs text-muted-foreground">
                  Create a campaign with an immutable <code className="font-mono">eval_cmd</code> to
                  evolve repository code across isolated Git worktrees with HGM clade selection.
                </p>
              </div>
            ) : (
              <div className="space-y-3 max-h-[50dvh] overflow-y-auto pr-1">
                {evolutionCampaigns.map((camp) => {
                  const variants = variantsByCampaign[camp.id] || [];
                  const botName = botNameById[camp.bot_id] || "";
                  return (
                    <div
                      key={camp.id}
                      className="rounded-lg border border-border bg-background/60 p-3.5 space-y-3"
                    >
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div className="min-w-0 flex-1 space-y-1">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="text-[13.5px] font-semibold text-foreground">
                              {camp.name}
                            </span>
                            <Badge variant={campaignStatusVariant(camp.status)}>
                              {camp.status}
                            </Badge>
                            <Badge variant="outline" className="font-mono text-[10.5px]">
                              gen {camp.current_generation}/{camp.max_generations}
                            </Badge>
                            {botName && (
                              <Badge variant="secondary" className="text-[10.5px]">
                                {botName}
                              </Badge>
                            )}
                          </div>
                          <p className="text-xs text-foreground/90">{camp.objective}</p>
                          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 font-mono text-[11px] text-muted-foreground">
                            <span>eval: {camp.eval_cmd}</span>
                            {camp.repo_path && (
                              <span className="truncate max-w-[280px]">{camp.repo_path}</span>
                            )}
                          </div>
                          {camp.protected_paths.length > 0 && (
                            <div className="flex flex-wrap items-center gap-1 pt-0.5">
                              <span className="text-[10.5px] text-muted-foreground">
                                protected:
                              </span>
                              {camp.protected_paths.map((pp) => (
                                <Badge key={pp} variant="outline" className="px-1.5 py-0 text-[10px]">
                                  {pp}
                                </Badge>
                              ))}
                            </div>
                          )}
                        </div>

                        <div className="flex shrink-0 items-center gap-1.5">
                          <Button
                            type="button"
                            variant="default"
                            size="xs"
                            disabled={camp.status === "running"}
                            onClick={() => handleStepCampaign(camp.id, camp.name)}
                          >
                            <Play className="h-3 w-3" />
                            Run Generation Step
                          </Button>
                          <Button
                            type="button"
                            variant="destructive"
                            size="xs"
                            onClick={() => handleDeleteCampaign(camp.id, camp.name)}
                            aria-label={`Delete campaign ${camp.name}`}
                          >
                            <Trash2 className="h-3 w-3" />
                            Delete
                          </Button>
                        </div>
                      </div>

                      {variants.length === 0 ? (
                        <div className="rounded-md border border-dashed border-border/70 px-3 py-2 text-[11.5px] text-muted-foreground">
                          No archived variants yet. Click{" "}
                          <span className="font-medium text-foreground">Run Generation Step</span>{" "}
                          to evaluate the first worktree mutation.
                        </div>
                      ) : (
                        <div className="space-y-1.5">
                          {variants.map((v) => (
                            <VariantRow
                              key={v.id}
                              variant={v}
                              onDiscard={handleDiscardVariant}
                            />
                          ))}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </TabsContent>

          {/* Tab 3: Friction Traces */}
          <TabsContent value="friction" className="mt-3 space-y-2">
            {evolutionEpisodes.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border bg-muted/15 px-4 py-8 text-center space-y-1.5">
                <div className="text-xs font-medium text-foreground">
                  No friction traces mined yet
                </div>
                <p className="text-xs text-muted-foreground">
                  Run <span className="font-medium text-foreground">Mine Friction</span> to extract
                  repeated tool failures, gate recoveries, and user corrections from session logs.
                </p>
              </div>
            ) : (
              <div className="space-y-2 max-h-[50dvh] overflow-y-auto pr-1">
                {evolutionEpisodes.map((ep) => {
                  const botName = botNameById[ep.bot_id] || "";
                  return (
                    <div
                      key={ep.id}
                      className="rounded-lg border border-border bg-background/60 p-3 space-y-1.5"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <Badge variant="warning">{frictionKindLabel(ep.kind)}</Badge>
                          {ep.tool_name && <Badge variant="info">{ep.tool_name}</Badge>}
                          <Badge variant="outline" className="font-mono tabular-nums">
                            ×{ep.occurrences}
                          </Badge>
                          <Badge variant={ep.consumed ? "secondary" : "success"}>
                            {ep.consumed ? "consumed" : "open"}
                          </Badge>
                          {botName && (
                            <Badge variant="outline" className="text-[10px]">
                              {botName}
                            </Badge>
                          )}
                        </div>
                        <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                          {formatDateTime(ep.mined_at)}
                        </span>
                      </div>

                      <div className="text-xs text-foreground/90 leading-relaxed">
                        <span className="font-medium text-muted-foreground">Error: </span>
                        {ep.error_summary}
                      </div>

                      {ep.recovery_summary && (
                        <div className="text-xs text-muted-foreground leading-relaxed">
                          <span className="font-medium text-foreground/80">Recovery: </span>
                          {ep.recovery_summary}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </TabsContent>
        </Tabs>
      </DialogContent>
    </Dialog>
  );
}
