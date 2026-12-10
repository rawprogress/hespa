import type { KnowledgeDoc } from "./types";

/** Name prefix of read-only notes from the external `[knowledge] vault_path`. */
export const KNOWLEDGE_VAULT_PREFIX = "vault:";

export function isVaultDoc(doc: { name: string; source?: string }): boolean {
  return doc.source === "vault" || doc.name.startsWith(KNOWLEDGE_VAULT_PREFIX);
}

/** Replaces the document with the same name (a full `knowledge_document` reply) or appends it. */
export function upsertKnowledgeDoc(docs: KnowledgeDoc[], doc: KnowledgeDoc): KnowledgeDoc[] {
  const idx = docs.findIndex((d) => d.name === doc.name);
  if (idx === -1) return [...docs, doc];
  const next = docs.slice();
  next[idx] = doc;
  return next;
}
