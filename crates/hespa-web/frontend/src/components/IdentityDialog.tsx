import { useState } from "react";
import { Link2, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { EmptyState } from "@/components/ui/states";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { identityKey } from "@/lib/identity";
import { useHespa } from "@/lib/store";

/** `/identity`: which chat identities on Telegram, Discord and Slack are the same person. */
export function IdentityDialog() {
  const { identityOpen, setIdentityOpen, identityGroups, linkIdentities, unlinkIdentity } =
    useHespa();
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);

  const submit = () => {
    const err = linkIdentities(draft);
    setError(err);
    if (err === null) setDraft("");
  };

  return (
    <Dialog open={identityOpen} onOpenChange={setIdentityOpen}>
      <DialogContent className="max-w-lg grid-cols-[minmax(0,1fr)]">
        <DialogHeader>
          <DialogTitle>Linked identities</DialogTitle>
          <DialogDescription>
            Linked identities share the routed session; replies go to the chat used last.
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-3">
          {identityGroups.length === 0 ? (
            <EmptyState
              compact
              icon={Link2}
              title="No linked identities yet"
              hint="Link the ids one person uses on different channels, separated by spaces."
              className="rounded-lg border border-dashed border-border py-6"
            />
          ) : (
            identityGroups.map((group, i) => (
              <section key={group.id} className="space-y-1.5">
                <h3 className="text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
                  Person {i + 1}
                </h3>
                <ul className="divide-y divide-border rounded-lg border border-border">
                  {group.identities.map((identity) => (
                    <li
                      key={identityKey(identity)}
                      className="flex items-center justify-between gap-3 px-3 py-2 text-xs"
                    >
                      <span className="min-w-0 truncate">
                        <span className="text-muted-foreground">{identity.channel}</span>
                        <span className="ml-2 font-mono text-foreground">{identity.external_id}</span>
                      </span>
                      <Button
                        variant="ghost"
                        size="sm"
                        className="h-7 px-2"
                        aria-label={`Unlink ${identityKey(identity)}`}
                        onClick={() => unlinkIdentity(identity)}
                      >
                        <X className="size-3.5" />
                      </Button>
                    </li>
                  ))}
                </ul>
              </section>
            ))
          )}
        </div>

        <form
          className="space-y-1.5"
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          <div className="flex gap-2">
            <Input
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              placeholder="telegram:123 slack:U0123"
              aria-label="Identities to link"
              className="font-mono text-xs"
            />
            <Button type="submit" size="sm" disabled={!draft.trim()}>
              <Link2 className="size-3.5" />
              Link
            </Button>
          </div>
          {error && <p className="text-xs text-destructive">{error}</p>}
          <p className="text-[11px] text-muted-foreground">
            Use the user id (or a chat/channel id). Linking an identity that is already linked
            merges the groups.
          </p>
        </form>
      </DialogContent>
    </Dialog>
  );
}
