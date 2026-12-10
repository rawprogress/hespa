import { useMemo } from "react";
import { Command } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { isMacPlatform, shortcutHelpRows, type ShortcutHelpRow } from "@/lib/shortcuts";
import { HESPA_SLASH_COMMANDS, useHespa } from "@/lib/store";

function Keys({ keys }: { keys: string[] }) {
  return (
    <span className="flex shrink-0 items-center gap-1">
      {keys.map((k) => (
        <kbd
          key={k}
          className="min-w-[1.5rem] rounded border border-border bg-muted px-1.5 py-0.5 text-center font-mono text-[11px] text-foreground"
        >
          {k}
        </kbd>
      ))}
    </span>
  );
}

function Section({ title, rows }: { title: string; rows: ShortcutHelpRow[] }) {
  return (
    <section className="space-y-1.5">
      <h3 className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
        {title}
      </h3>
      <ul className="divide-y divide-border rounded-lg border border-border">
        {rows.map((row) => (
          <li key={row.label} className="flex items-center justify-between gap-3 px-3 py-2 text-xs">
            <span className="min-w-0">
              <span className="text-foreground">{row.label}</span>
              {row.note && <span className="ml-1.5 text-muted-foreground">· {row.note}</span>}
            </span>
            <Keys keys={row.keys} />
          </li>
        ))}
      </ul>
    </section>
  );
}

/** `⌘/` / `/help`: keyboard shortcuts plus the slash command reference. */
export function ShortcutsDialog() {
  const { shortcutsOpen, setShortcutsOpen, setPaletteOpen } = useHespa();
  const rows = useMemo(() => shortcutHelpRows(isMacPlatform()), []);

  return (
    <Dialog open={shortcutsOpen} onOpenChange={setShortcutsOpen}>
      <DialogContent className="max-w-lg grid-cols-[minmax(0,1fr)]">
        <DialogHeader>
          <DialogTitle>Keyboard shortcuts</DialogTitle>
          <DialogDescription>
            Browsers keep some shortcuts for themselves in a normal tab; they all work in the
            installed app.
          </DialogDescription>
        </DialogHeader>
        <Section title="Anywhere" rows={rows.global} />
        <Section title="Composer" rows={rows.composer} />
        <section className="space-y-1.5">
          <h3 className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
            Slash commands
          </h3>
          <ul className="max-h-56 overflow-y-auto rounded-lg border border-border">
            {HESPA_SLASH_COMMANDS.map((c) => (
              <li
                key={c.name}
                className="flex items-baseline gap-2 border-b border-border px-3 py-1.5 text-xs last:border-b-0"
              >
                <code className="shrink-0 font-mono text-foreground">{c.name}</code>
                {c.hint && (
                  <code className="shrink-0 font-mono text-[11px] text-muted-foreground">
                    {c.hint}
                  </code>
                )}
                <span className="min-w-0 truncate text-muted-foreground">{c.desc}</span>
              </li>
            ))}
          </ul>
        </section>
        <DialogFooter>
          <Button
            variant="outline"
            onClick={() => {
              setShortcutsOpen(false);
              setPaletteOpen(true);
            }}
          >
            <Command className="h-3.5 w-3.5" />
            Command palette
          </Button>
          <Button variant="secondary" onClick={() => setShortcutsOpen(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
