import { useEffect, useState } from "react";
import { AlertTriangle, Check, Clock } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { NativeSelect } from "@/components/ui/input";
import type { GalleryEntry } from "@/lib/types";
import { useHespa } from "@/lib/store";
import { cn } from "@/lib/utils";

/** Selectable list of ready-made routines (onboarding step 3, Routines → Recipes). */
export function RecipeList({
  entries,
  picked,
  onToggle,
  existing = [],
}: {
  entries: GalleryEntry[];
  picked: string[];
  onToggle: (id: string) => void;
  /** Recipe ids that already exist as routines on the target bot. */
  existing?: string[];
}) {
  if (entries.length === 0) {
    return (
      <div className="py-8 text-center text-xs text-muted-foreground">Loading recipes…</div>
    );
  }
  return (
    <div className="divide-y divide-border rounded-lg border border-border bg-card">
      {entries.map((e) => {
        const added = existing.includes(e.recipe.id);
        const on = added || picked.includes(e.recipe.id);
        return (
          <button
            key={e.recipe.id}
            type="button"
            onClick={() => onToggle(e.recipe.id)}
            aria-pressed={on}
            disabled={added}
            className="flex w-full cursor-pointer items-start gap-2.5 px-3 py-2.5 text-left hover:bg-accent/50 disabled:cursor-default disabled:opacity-60 disabled:hover:bg-transparent"
          >
            <span
              className={cn(
                "mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded border",
                on ? "border-foreground bg-foreground text-background" : "border-border"
              )}
            >
              {on && <Check className="h-3 w-3" />}
            </span>
            <span className="min-w-0 flex-1 space-y-0.5">
              <span className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-medium text-foreground">{e.recipe.name}</span>
                <span className="inline-flex items-center gap-1 font-mono text-[10.5px] text-muted-foreground">
                  <Clock className="h-3 w-3" />
                  {e.recipe.schedule_label}
                </span>
                {added && (
                  <span className="text-[10.5px] text-emerald-600 dark:text-emerald-400">
                    added
                  </span>
                )}
                {!added && !e.available && (
                  <span className="inline-flex items-center gap-1 text-[10.5px] text-amber-600 dark:text-amber-400">
                    <AlertTriangle className="h-3 w-3" />
                    needs {e.missing_bins.join(", ")}
                  </span>
                )}
              </span>
              <span className="block text-[11.5px] text-muted-foreground">
                {e.recipe.description}
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
}

/** Dialog: create ready-made routines on a chosen bot. */
export function RecipeGalleryDialog({
  open,
  onOpenChange,
  initialBotId,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initialBotId?: string;
}) {
  const { bots, jobs, galleryEntries, refreshCatalog, applyGalleryRecipes, sendFrame } =
    useHespa();
  const [botId, setBotId] = useState(initialBotId || bots[0]?.id || "");
  const [picked, setPicked] = useState<string[]>([]);

  useEffect(() => {
    if (!open) return;
    refreshCatalog();
    sendFrame({ type: "list_jobs", bot_id: null }, { silent: true });
    setPicked([]);
    setBotId(initialBotId || bots[0]?.id || "");
  }, [open]); // eslint-disable-line react-hooks/exhaustive-deps

  const existing = jobs.filter((j) => j.bot_id === botId).map((j) => j.name);
  const fresh = picked.filter((id) => !existing.includes(id));

  const toggle = (id: string) =>
    setPicked((cur) => (cur.includes(id) ? cur.filter((x) => x !== id) : [...cur, id]));

  const create = () => {
    const recipes = galleryEntries.filter((e) => fresh.includes(e.recipe.id)).map((e) => e.recipe);
    if (botId && recipes.length > 0) applyGalleryRecipes(botId, recipes);
    onOpenChange(false);
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle>Routine recipes</DialogTitle>
          <DialogDescription>
            Ready-made routines. Pick any, edit or remove them later in Routines.
          </DialogDescription>
        </DialogHeader>
        <div className="flex items-center gap-2">
          <span className="text-xs text-muted-foreground">Bot:</span>
          <NativeSelect
            value={botId}
            onChange={(e) => setBotId(e.target.value)}
            className="h-7 w-48 text-xs"
          >
            {bots.map((b) => (
              <option key={b.id} value={b.id}>
                {b.name}
              </option>
            ))}
          </NativeSelect>
        </div>
        <RecipeList
          entries={galleryEntries}
          picked={picked}
          onToggle={toggle}
          existing={existing}
        />
        <DialogFooter>
          <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button type="button" onClick={create} disabled={!botId || fresh.length === 0}>
            Create {fresh.length > 0 ? fresh.length : ""} routine{fresh.length === 1 ? "" : "s"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** App-level recipe gallery bound to the store (`/recipes`). */
export function GlobalRecipeGallery() {
  const { recipesOpen, setRecipesOpen, activeBotId } = useHespa();
  return (
    <RecipeGalleryDialog
      open={recipesOpen}
      onOpenChange={setRecipesOpen}
      initialBotId={activeBotId || undefined}
    />
  );
}
