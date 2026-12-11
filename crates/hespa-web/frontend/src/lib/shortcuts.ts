// Global keyboard shortcuts of the Web PWA.
//
// Browsers keep some ⌘/Ctrl combinations for themselves in a normal tab (⌘/Ctrl+1–9 switch
// tabs, ⌘/Ctrl+N opens a window); they reach the page in the installed app. Alt+1–9 and
// Alt+N work everywhere, but only outside text fields, because Option/Alt + digit types
// characters such as brackets on many keyboard layouts.

export type ShortcutAction =
  | { type: "palette" }
  | { type: "help" }
  | { type: "interrupt" }
  | { type: "new_thread" }
  | { type: "panel"; side: "left" | "right" }
  | { type: "bot"; index: number };

export type KeyLike = Pick<
  KeyboardEvent,
  "key" | "code" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey"
>;

function digitIndex(code: string): number | null {
  const m = /^Digit([1-9])$/.exec(code);
  return m ? Number(m[1]) - 1 : null;
}

/**
 * Maps a keydown to a shortcut. `inEditable` is true while focus is in a text field;
 * Alt fallbacks are ignored there.
 */
export function matchShortcut(e: KeyLike, inEditable: boolean): ShortcutAction | null {
  const mod = e.metaKey || e.ctrlKey;
  if (mod && !e.altKey && !e.shiftKey) {
    const key = e.key.toLowerCase();
    if (key === "k") return { type: "palette" };
    if (key === "/" || e.code === "Slash") return { type: "help" };
    if (key === "." || e.code === "Period") return { type: "interrupt" };
    if (e.code === "KeyN") return { type: "new_thread" };
    if (e.code === "KeyB" || e.key === "[") return { type: "panel", side: "left" };
    if (e.code === "KeyI" || e.key === "]") return { type: "panel", side: "right" };
    const idx = digitIndex(e.code);
    if (idx !== null) return { type: "bot", index: idx };
    return null;
  }
  if (e.altKey && !mod && !e.shiftKey && !inEditable) {
    if (e.code === "KeyN") return { type: "new_thread" };
    const idx = digitIndex(e.code);
    if (idx !== null) return { type: "bot", index: idx };
  }
  return null;
}

export function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || typeof (target as HTMLElement).tagName !== "string") return false;
  const el = target as HTMLElement;
  const tag = el.tagName.toLowerCase();
  return tag === "input" || tag === "textarea" || tag === "select" || el.isContentEditable;
}

export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  const platform =
    (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform ||
    navigator.platform ||
    navigator.userAgent;
  return /mac|iphone|ipad|ipod/i.test(platform);
}

export type ShortcutHelpRow = { keys: string[]; label: string; note?: string };

/** Rows for the "Keyboard shortcuts" overlay. */
export function shortcutHelpRows(mac: boolean): { global: ShortcutHelpRow[]; composer: ShortcutHelpRow[] } {
  const mod = mac ? "⌘" : "Ctrl";
  const alt = mac ? "⌥" : "Alt";
  return {
    global: [
      { keys: [mod, "K"], label: "Command palette" },
      { keys: [mod, "/"], label: "Keyboard shortcuts" },
      { keys: [mod, "1–9"], label: "Switch to bot 1–9", note: `${alt}+1–9 in a browser tab` },
      { keys: [mod, "N"], label: "New thread", note: `${alt}+N in a browser tab` },
      { keys: [mod, "."], label: "Interrupt the running turn" },
      { keys: [mod, "B"], label: "Navigation panel", note: `${mod}+[ also works` },
      { keys: [mod, "I"], label: "Session panel", note: `${mod}+] also works` },
      { keys: ["Esc"], label: "Close a floating panel" },
    ],
    composer: [
      { keys: ["Enter"], label: "Send (newline on touch keyboards)" },
      { keys: ["Shift", "Enter"], label: "Newline" },
      { keys: ["↑"], label: "Previous prompt (empty composer)" },
      { keys: ["↓"], label: "Next prompt / back to draft" },
      { keys: ["Esc"], label: "Interrupt the running turn" },
      { keys: ["/"], label: "Slash commands" },
      { keys: ["@"], label: "Reference a file or context" },
    ],
  };
}
