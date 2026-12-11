import { useState } from "react";
import { AlertTriangle, CheckCircle2, ExternalLink, Plus, RefreshCw } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import type { CatalogEntry } from "@/lib/types";
import { useHespa } from "@/lib/store";

function StatusBadge({ entry }: { entry: CatalogEntry }) {
  if (entry.installed) {
    return (
      <Badge variant="info">
        <CheckCircle2 className="h-3 w-3" />
        Added
      </Badge>
    );
  }
  if (entry.available) {
    return (
      <Badge variant="success">
        <CheckCircle2 className="h-3 w-3" />
        Ready
      </Badge>
    );
  }
  const missing = [...entry.missing_bins, ...entry.missing_env.map((e) => `$${e}`)];
  return (
    <Badge variant="warning" title={`Missing: ${missing.join(", ")}`}>
      <AlertTriangle className="h-3 w-3" />
      Needs {missing.join(", ")}
    </Badge>
  );
}

/** Curated catalog of well-known MCP servers and skills with availability status. */
export function CatalogPanel({ onClose }: { onClose: () => void }) {
  const { catalogEntries, addCatalogRecipe, refreshCatalog } = useHespa();
  const [expanded, setExpanded] = useState<string | null>(null);

  return (
    <div className="space-y-3 rounded-xl border border-border bg-card p-4 shadow-xs">
      <div className="flex items-center justify-between gap-2">
        <div>
          <div className="text-xs font-semibold text-foreground">MCP &amp; Skill Catalog</div>
          <div className="text-2xs text-muted-foreground">
            Well-known public servers. Availability is checked on the daemon host (binaries on
            PATH, environment variables). Secrets stay in your environment.
          </div>
        </div>
        <div className="flex items-center gap-1.5">
          <Button type="button" variant="ghost" size="xs" onClick={() => refreshCatalog()}>
            <RefreshCw className="h-3 w-3" />
            Refresh
          </Button>
          <Button type="button" variant="ghost" size="xs" onClick={onClose}>
            Close
          </Button>
        </div>
      </div>
      {catalogEntries.length === 0 ? (
        <div className="py-6 text-center text-xs text-muted-foreground">Loading catalog…</div>
      ) : (
        <div className="divide-y divide-border rounded-lg border border-border">
          {catalogEntries.map((entry) => {
            const r = entry.recipe;
            const open = expanded === r.id;
            return (
              <div key={r.id} className="space-y-2 px-3 py-2.5">
                <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                  <button
                    type="button"
                    className="min-w-0 cursor-pointer space-y-1 text-left"
                    onClick={() => setExpanded(open ? null : r.id)}
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-sm font-semibold text-foreground">{r.name}</span>
                      <Badge variant={r.kind === "mcp" ? "info" : "secondary"}>{r.kind}</Badge>
                      <Badge variant="outline">{r.category}</Badge>
                      <StatusBadge entry={entry} />
                    </div>
                    <p className="text-xs text-muted-foreground">{r.description}</p>
                  </button>
                  <Button
                    type="button"
                    variant={entry.installed ? "ghost" : "outline"}
                    size="xs"
                    disabled={entry.installed}
                    onClick={() => addCatalogRecipe(r.id)}
                  >
                    <Plus className="h-3 w-3" />
                    {entry.installed ? "In library" : "Add"}
                  </Button>
                </div>
                {open && (
                  <dl className="grid grid-cols-[88px_minmax(0,1fr)] gap-x-3 gap-y-1 text-2xs">
                    {r.requires_bins.length > 0 && (
                      <>
                        <dt className="text-muted-foreground">Needs</dt>
                        <dd className="font-mono text-foreground">{r.requires_bins.join(", ")}</dd>
                      </>
                    )}
                    {r.requires_env.length > 0 && (
                      <>
                        <dt className="text-muted-foreground">Env</dt>
                        <dd className="font-mono text-foreground">{r.requires_env.join(", ")}</dd>
                      </>
                    )}
                    <dt className="text-muted-foreground">Install</dt>
                    <dd className="text-foreground">{r.install_hint}</dd>
                    <dt className="text-muted-foreground">Setup</dt>
                    <dd className="text-foreground">{r.setup_hint}</dd>
                    <dt className="text-muted-foreground">Docs</dt>
                    <dd>
                      <a
                        href={r.homepage}
                        target="_blank"
                        rel="noreferrer"
                        className="inline-flex items-center gap-1 text-foreground underline-offset-2 hover:underline"
                      >
                        {r.homepage}
                        <ExternalLink className="h-3 w-3" />
                      </a>
                    </dd>
                  </dl>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
