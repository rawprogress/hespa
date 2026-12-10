import type { ChannelKind, IdentityRef } from "@/lib/types";

const CHANNEL_ALIASES: Record<string, ChannelKind> = {
  telegram: "telegram",
  tg: "telegram",
  discord: "discord",
  dc: "discord",
  slack: "slack",
};

/** Parses `channel:id` (`tg:` / `dc:` short forms), mirroring the daemon's rules. */
export function parseIdentity(raw: string): IdentityRef | string {
  const text = raw.trim();
  const idx = text.indexOf(":");
  if (idx < 0) return `\`${text}\` is not \`channel:id\` (e.g. telegram:123, slack:U0123)`;
  const channelRaw = text.slice(0, idx).trim().toLowerCase();
  const channel = CHANNEL_ALIASES[channelRaw];
  if (!channel) return `unknown channel \`${channelRaw}\` (telegram, discord or slack)`;
  const id = text.slice(idx + 1).trim();
  if (!id || id.length > 64 || /[\s:]/.test(id)) return `invalid ${channel} id \`${id}\``;
  return { channel, external_id: id };
}

/** Parses a whitespace-separated identity list; returns the first error message. */
export function parseIdentities(raw: string): IdentityRef[] | string {
  const out: IdentityRef[] = [];
  for (const word of raw.split(/[\s,]+/).filter(Boolean)) {
    const parsed = parseIdentity(word);
    if (typeof parsed === "string") return parsed;
    out.push(parsed);
  }
  return out;
}

export function identityKey(r: IdentityRef): string {
  return `${r.channel}:${r.external_id}`;
}
