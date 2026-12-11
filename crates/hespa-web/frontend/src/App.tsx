import { useState } from "react";
import { X } from "lucide-react";
import { BackgroundTasksDialog } from "@/components/BackgroundTasks";
import { ChannelsDialog } from "@/components/ChannelsDialog";
import { SendToChannelDialog } from "@/components/SendToChannelDialog";
import { AuthGate } from "@/components/AuthGate";
import { CommandPalette } from "@/components/CommandPalette";
import { Composer } from "@/components/Composer";
import { DevicesDialog } from "@/components/DevicesDialog";
import { HubDialog } from "@/components/HubDialog";
import { IdentityDialog } from "@/components/IdentityDialog";
import { DiffReviewDialog } from "@/components/DiffReviewDialog";
import { EvolutionModal } from "@/components/EvolutionModal";
import { InboxSheet } from "@/components/InboxSheet";
import { WorkspaceModals } from "@/components/Modals";
import { OnboardingWizard } from "@/components/OnboardingWizard";
import { ShortcutsDialog } from "@/components/ShortcutsDialog";
import { GlobalRecipeGallery } from "@/components/RecipeGallery";
import { ConfigIssuesDialog } from "@/components/ConfigIssuesDialog";
import { MaintenanceDialog } from "@/components/MaintenanceDialog";
import { SidebarContent } from "@/components/Sidebar";
import { Timeline } from "@/components/Timeline";
import { Topbar } from "@/components/Topbar";
import { ConnectionBanner } from "@/components/ConnectionBanner";
import {
  UpdateReloadNotice,
  UpdatesDialog,
  WhatsNewDialog,
} from "@/components/UpdateUI";
import { Button } from "@/components/ui/button";
import { Sheet, SheetContent, SheetTitle } from "@/components/ui/sheet";
import { HooksView, JobsView, RemindDialog } from "@/components/views/AutomationViews";
import { MissionControlView, NeedsYouView } from "@/components/views/CockpitViews";
import { KanbanView } from "@/components/views/KanbanView";
import { MemoryView } from "@/components/views/MemoryView";
import { PlaybooksView } from "@/components/views/PlaybooksView";
import {
  AuditView,
  KnowledgeView,
  LibraryView,
  QuotaView,
} from "@/components/views/WorkspaceViews";
import { HespaProvider, useHespa } from "@/lib/store";
import { cn } from "@/lib/utils";

function WorkspaceShell() {
  const {
    activeView,
    mobileSidebarOpen,
    setMobileSidebarOpen,
    toast,
    dismissToast,
  } = useHespa();

  const [composerPrefill, setComposerPrefill] = useState<string | null>(null);

  return (
    <div className="flex h-full w-full overflow-hidden bg-background text-foreground">
      {/* Desktop Sidebar */}
      <aside
        aria-label="Workspace navigation"
        className="hidden h-full w-[272px] shrink-0 border-r border-sidebar-border lg:block"
      >
        <SidebarContent />
      </aside>

      {/* Mobile Sidebar Sheet */}
      <Sheet open={mobileSidebarOpen} onOpenChange={setMobileSidebarOpen}>
        <SheetContent side="left" hideClose className="p-0">
          <SheetTitle className="sr-only">Workspace Navigation</SheetTitle>
          <SidebarContent />
        </SheetContent>
      </Sheet>

      {/* Main Content Column */}
      <main className="relative flex min-w-0 flex-1 flex-col overflow-hidden">
        <Topbar />
        <ConnectionBanner />

        {/* Toast Stack: persistent reload notice + transient toast. Mobile: top, below the
            topbar (clear of the composer and keyboard); desktop: bottom-right, above the
            composer (clear of every view's toolbar). */}
        <div className="pointer-events-none fixed inset-x-[max(1rem,env(safe-area-inset-left))] top-[calc(3.5rem+env(safe-area-inset-top))] z-50 flex flex-col items-center gap-2 lg:inset-x-auto lg:right-[max(1.5rem,env(safe-area-inset-right))] lg:top-auto lg:bottom-[calc(8.5rem+env(safe-area-inset-bottom))] lg:w-max lg:max-w-[420px] lg:items-end [&>*]:pointer-events-auto">
          <UpdateReloadNotice />
          {toast && (
            <div
              role="status"
              aria-live="polite"
              className={cn(
                "flex max-w-full items-center gap-2.5 rounded-lg border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-lg",
                toast.ok ? "border-emerald-500/40" : "border-destructive/50"
              )}
            >
              <span className="flex-1">{toast.text}</span>
              {toast.actionLabel && toast.onAction && (
                <Button
                  variant="default"
                  size="xs"
                  onClick={() => {
                    toast.onAction?.();
                    dismissToast();
                  }}
                >
                  {toast.actionLabel}
                </Button>
              )}
              <button
                type="button"
                onClick={dismissToast}
                aria-label="Dismiss"
                className="rounded p-0.5 text-muted-foreground hover:text-foreground cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
        </div>

        {/* Active Workspace View */}
        {activeView === "chat" && (
          <>
            <Timeline onPrefillComposer={setComposerPrefill} />
            <Composer
              prefill={composerPrefill}
              onPrefillConsumed={() => setComposerPrefill(null)}
            />
          </>
        )}
        {activeView === "kanban" && <KanbanView />}
        {activeView === "playbooks" && <PlaybooksView />}
        {activeView === "memory" && <MemoryView />}
        {activeView === "jobs" && <JobsView />}
        {activeView === "hooks" && <HooksView />}
        {activeView === "library" && <LibraryView />}
        {activeView === "knowledge" && <KnowledgeView />}
        {activeView === "audit" && <AuditView />}
        {activeView === "quota" && <QuotaView />}
        {activeView === "needs_you" && <NeedsYouView />}
        {activeView === "mission_control" && <MissionControlView />}
      </main>

      <InboxSheet />
      <CommandPalette />
      <BackgroundTasksDialog />
      <DiffReviewDialog />
      <EvolutionModal />
      <OnboardingWizard />
      <GlobalRecipeGallery />
      <DevicesDialog />
      <ChannelsDialog />
      <SendToChannelDialog />
      <IdentityDialog />
      <HubDialog />
      <ShortcutsDialog />
      <ConfigIssuesDialog />
      <MaintenanceDialog />
      <WorkspaceModals />
      <RemindDialog />
      <UpdatesDialog />
      <WhatsNewDialog />
    </div>
  );
}

export default function App() {
  return (
    <AuthGate>
      <HespaProvider>
        <WorkspaceShell />
      </HespaProvider>
    </AuthGate>
  );
}
