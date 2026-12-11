// Workspace areas: titles, one-line descriptions and default panel size. Areas open in the
// right edge panel next to the chat (components/shell/RightPanel.tsx).

import type { ActiveView } from "./types";

export type AreaView = Exclude<ActiveView, "chat">;

export const VIEW_TITLES: Record<ActiveView, string> = {
  chat: "Chat",
  kanban: "Kanban",
  playbooks: "Playbooks",
  memory: "Memory",
  jobs: "Routines",
  hooks: "Hooks",
  library: "Library",
  knowledge: "Docs",
  audit: "Audit",
  quota: "Quota",
  needs_you: "Needs you",
  mission_control: "Mission Control",
};

/** One-line description under an area title. */
export const VIEW_HINTS: Record<AreaView, string> = {
  kanban: "Tasks your bots pick up and ship",
  playbooks: "Multi-media handbooks bots can follow",
  memory: "Facts your bots remember",
  jobs: "Scheduled and triggered work",
  hooks: "Event hooks and webhooks",
  library: "Skills, MCP servers and prompts",
  knowledge: "Shared knowledge docs",
  audit: "Everything bots did, live",
  quota: "Usage windows and spend per engine",
  needs_you: "Permissions, questions and reviews waiting on you",
  mission_control: "Everything running right now",
};

/** Boards that open expanded (nearly the whole window) instead of at the area width. */
const WIDE_VIEWS: ReadonlySet<ActiveView> = new Set<ActiveView>(["kanban", "mission_control", "audit"]);

export function isWideView(view: ActiveView): boolean {
  return WIDE_VIEWS.has(view);
}

export function isAreaView(view: ActiveView): view is AreaView {
  return view !== "chat";
}
