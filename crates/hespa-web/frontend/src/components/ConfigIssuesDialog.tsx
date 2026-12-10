import { AlertTriangle, RefreshCw } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  CONFIG_ISSUE_KIND_LABELS,
  configIssueCount,
  configIssueLocation,
  sortConfigIssues,
} from "@/lib/configIssues";
import { useHespa } from "@/lib/store";

/** Top-bar chip shown while the daemon reports configuration problems. */
export function ConfigIssuesIndicator() {
  const { configIssues, setConfigIssuesOpen, recheckConfig } = useHespa();
  if (configIssues.length === 0) return null;
  return (
    <button
      type="button"
      onClick={() => {
        setConfigIssuesOpen(true);
        recheckConfig();
      }}
      title={`${configIssueCount(configIssues.length)}: open the list`}
      className="inline-flex items-center gap-1 rounded-md border border-amber-500/40 bg-amber-500/10 px-2 py-1 font-mono text-[11px] text-amber-600 transition-colors hover:bg-amber-500/15 dark:text-amber-400"
    >
      <AlertTriangle className="h-3 w-3" />
      {configIssues.length} config
    </button>
  );
}

/** `/config-issues`: unknown keys, a newer `config_version`, unreadable stored settings. */
export function ConfigIssuesDialog() {
  const { configIssues, configIssuesOpen, setConfigIssuesOpen, recheckConfig } = useHespa();
  const issues = sortConfigIssues(configIssues);
  return (
    <Dialog open={configIssuesOpen} onOpenChange={setConfigIssuesOpen}>
      <DialogContent className="max-w-2xl grid-cols-[minmax(0,1fr)]">
        <DialogHeader>
          <DialogTitle>Config problems</DialogTitle>
          <DialogDescription>
            Unknown keys are ignored, so a typo silently keeps the default. The daemon warns at start;{" "}
            <code className="font-mono">hespa config validate</code> fails on these.
          </DialogDescription>
        </DialogHeader>
        {issues.length === 0 ? (
          <p className="rounded-lg border border-border px-3 py-6 text-center text-xs text-muted-foreground">
            No configuration problems: config.toml, .hespa.toml files and stored settings read cleanly.
          </p>
        ) : (
          <ul className="max-h-[60vh] divide-y divide-border overflow-y-auto rounded-lg border border-border">
            {issues.map((issue) => (
              <li key={`${issue.file}:${issue.line}:${issue.key}:${issue.kind}`} className="space-y-1 px-3 py-2.5 text-xs">
                <div className="flex min-w-0 items-center gap-2">
                  <Badge
                    variant={issue.kind === "invalid" || issue.kind === "unreadable" ? "destructive" : "warning"}
                  >
                    {CONFIG_ISSUE_KIND_LABELS[issue.kind] ?? issue.kind}
                  </Badge>
                  <span className="truncate font-mono text-[11px] text-foreground" title={configIssueLocation(issue)}>
                    {configIssueLocation(issue)}
                  </span>
                </div>
                <p className="text-muted-foreground">
                  {issue.message}
                  {issue.suggestion && (
                    <>
                      {" "}
                      — did you mean <code className="font-mono text-foreground">{issue.suggestion}</code>?
                    </>
                  )}
                </p>
              </li>
            ))}
          </ul>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={recheckConfig}>
            <RefreshCw className="h-3.5 w-3.5" />
            Re-check
          </Button>
          <Button variant="secondary" onClick={() => setConfigIssuesOpen(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
