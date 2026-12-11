// Bot avatar helpers (components/BotAvatar.tsx).

/** Stable hue (0–359) from a bot name, so a bot keeps its tint everywhere. */
export function nameHue(name: string): number {
  let h = 0;
  for (const c of name) h = (h * 31 + (c.codePointAt(0) ?? 0)) % 360;
  return h;
}

/** Two-letter monogram from the first word of a name ("claude-dev" → "Cl"). */
export function monogram(name: string): string {
  const word = name.replace(/[^\p{L}\p{N}]+/gu, " ").trim().split(/\s+/)[0] ?? "";
  const chars = Array.from(word);
  if (chars.length === 0) return "?";
  return (chars[0] ?? "").toUpperCase() + (chars[1] ?? "").toLowerCase();
}
