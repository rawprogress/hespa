import type { KnowledgeDoc } from "./types";

/** Name prefix of read-only notes from the external `[knowledge] vault_path`. */
export const KNOWLEDGE_VAULT_PREFIX = "vault:";

export function isVaultDoc(doc: { name: string; source?: string }): boolean {
  return doc.source === "vault" || doc.name.startsWith(KNOWLEDGE_VAULT_PREFIX);
}

/** List label of a document: vault notes without the `vault:` prefix (the source is shown separately). */
export function knowledgeDocLabel(name: string): string {
  return name.startsWith(KNOWLEDGE_VAULT_PREFIX) ? name.slice(KNOWLEDGE_VAULT_PREFIX.length) : name;
}

/** Replaces the document with the same name (a full `knowledge_document` reply) or appends it. */
export function upsertKnowledgeDoc(docs: KnowledgeDoc[], doc: KnowledgeDoc): KnowledgeDoc[] {
  const idx = docs.findIndex((d) => d.name === doc.name);
  if (idx === -1) return [...docs, doc];
  const next = docs.slice();
  next[idx] = doc;
  return next;
}

/** File slug the daemon stores a shared doc under (mirrors `hespa_proto::knowledge_doc_slug`):
 *  `Deploy Playbook.md` → `deploy-playbook`; `null` for names the daemon rejects. */
export function knowledgeDocSlug(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || /[\0/\\]/.test(trimmed) || trimmed.includes("..")) return null;
  const stem = trimmed.toLowerCase().endsWith(".md") ? trimmed.slice(0, -3) : trimmed;
  let slug = "";
  let prevDash = false;
  for (const ch of stem) {
    if (/^[A-Za-z0-9_]$/.test(ch)) {
      slug += ch.toLowerCase();
      prevDash = false;
    } else if ((ch === "-" || /^\s$/.test(ch) || ch === ".") && !prevDash && slug !== "") {
      slug += "-";
      prevDash = true;
    } else if (!(ch === "-" || ch === "_" || /^\s$/.test(ch) || ch === ".")) {
      return null;
    }
  }
  slug = slug.replace(/-+$/, "");
  return slug === "" ? null : slug;
}

/** A save or delete that waits for the daemon's `knowledge_list` to confirm it. */
export type PendingKnowledgeOp =
  | { kind: "save"; slug: string; content: string }
  | { kind: "delete"; slug: string };

/** Whether `docs` (a fresh `knowledge_list`) shows the pending operation done. */
export function knowledgeOpDone(op: PendingKnowledgeOp, docs: KnowledgeDoc[]): boolean {
  const doc = docs.find((d) => !isVaultDoc(d) && knowledgeDocSlug(d.name) === op.slug);
  return op.kind === "save" ? doc?.content === op.content : !doc;
}
