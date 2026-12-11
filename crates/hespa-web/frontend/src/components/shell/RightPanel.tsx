// Content of the right edge panel: a workspace area (Memory, Kanban, …) when one is open,
// otherwise the session inspector. Areas load as separate chunks.

import { Suspense } from "react";
import { ArrowLeft } from "lucide-react";
import { ViewFallback } from "@/components/Deferred";
import { PanelControls } from "@/components/shell/EdgePanels";
import { SessionInspector } from "@/components/shell/SessionInspector";
import { lazyNamed } from "@/lib/lazy";
import { useHespa } from "@/lib/store";
import { VIEW_HINTS, VIEW_TITLES, isAreaView, type AreaView } from "@/lib/views";

const automationViews = () => import("@/components/views/AutomationViews");
const cockpitViews = () => import("@/components/views/CockpitViews");
const workspaceViews = () => import("@/components/views/WorkspaceViews");
const KanbanView = lazyNamed(() => import("@/components/views/KanbanView"), "KanbanView");
const PlaybooksView = lazyNamed(() => import("@/components/views/PlaybooksView"), "PlaybooksView");
const MemoryView = lazyNamed(() => import("@/components/views/MemoryView"), "MemoryView");
const JobsView = lazyNamed(automationViews, "JobsView");
const HooksView = lazyNamed(automationViews, "HooksView");
const LibraryView = lazyNamed(workspaceViews, "LibraryView");
const KnowledgeView = lazyNamed(workspaceViews, "KnowledgeView");
const AuditView = lazyNamed(workspaceViews, "AuditView");
const QuotaView = lazyNamed(workspaceViews, "QuotaView");
const NeedsYouView = lazyNamed(cockpitViews, "NeedsYouView");
const MissionControlView = lazyNamed(cockpitViews, "MissionControlView");

function AreaBody({ view }: { view: AreaView }) {
  switch (view) {
    case "kanban":
      return <KanbanView />;
    case "playbooks":
      return <PlaybooksView />;
    case "memory":
      return <MemoryView />;
    case "jobs":
      return <JobsView />;
    case "hooks":
      return <HooksView />;
    case "library":
      return <LibraryView />;
    case "knowledge":
      return <KnowledgeView />;
    case "audit":
      return <AuditView />;
    case "quota":
      return <QuotaView />;
    case "needs_you":
      return <NeedsYouView />;
    case "mission_control":
      return <MissionControlView />;
  }
}

export function RightPanelContent() {
  const { activeView, setActiveView } = useHespa();
  if (!isAreaView(activeView)) return <SessionInspector />;
  return (
    <div className="safe-top safe-bottom flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-12 shrink-0 items-center gap-1 border-b border-border py-1.5 pl-1.5 pr-2">
        <button
          type="button"
          onClick={() => setActiveView("chat")}
          aria-label="Back to session"
          title="Back to session"
          className="hespa-press inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-md text-subtle-foreground hover:bg-accent hover:text-foreground cursor-pointer md:h-7 md:w-7"
        >
          <ArrowLeft className="h-4 w-4" />
        </button>
        <div className="mr-auto flex min-w-0 items-baseline gap-2.5 pl-1">
          <h2 className="truncate text-sm font-semibold text-foreground">{VIEW_TITLES[activeView]}</h2>
          <span className="hidden truncate text-xs text-subtle-foreground md:inline">{VIEW_HINTS[activeView]}</span>
        </div>
        <PanelControls side="right" expandable />
      </div>
      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
        <Suspense fallback={<ViewFallback />}>
          <AreaBody view={activeView} />
        </Suspense>
      </div>
    </div>
  );
}
