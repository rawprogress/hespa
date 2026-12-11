import { Suspense, useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, X } from "lucide-react";
import { AuthGate } from "@/components/AuthGate";
import { BackgroundTasksDialog } from "@/components/BackgroundTasks";
import { ConfigIssuesDialog } from "@/components/ConfigIssuesDialog";
import { Composer } from "@/components/Composer";
import { InboxSheet } from "@/components/InboxSheet";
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
import { HespaProvider, useHespa } from "@/lib/store";
import { cn } from "@/lib/utils";
import { lazyNamed, preloadLazyChunks } from "@/lib/lazy";
import { MountWhen, ViewFallback } from "@/components/Deferred";

// Views other than the chat and dialogs closed on startup load as separate chunks.
const automationViews = () => import("@/components/views/AutomationViews");
const cockpitViews = () => import("@/components/views/CockpitViews");
const workspaceViews = () => import("@/components/views/WorkspaceViews");
const KanbanView = lazyNamed(() => import("@/components/views/KanbanView"), "KanbanView");
const PlaybooksView = lazyNamed(() => import("@/components/views/PlaybooksView"), "PlaybooksView");
const MemoryView = lazyNamed(() => import("@/components/views/MemoryView"), "MemoryView");
const JobsView = lazyNamed(automationViews, "JobsView");
const HooksView = lazyNamed(automationViews, "HooksView");
const RemindDialog = lazyNamed(automationViews, "RemindDialog");
const LibraryView = lazyNamed(workspaceViews, "LibraryView");
const KnowledgeView = lazyNamed(workspaceViews, "KnowledgeView");
const AuditView = lazyNamed(workspaceViews, "AuditView");
const QuotaView = lazyNamed(workspaceViews, "QuotaView");
const NeedsYouView = lazyNamed(cockpitViews, "NeedsYouView");
const MissionControlView = lazyNamed(cockpitViews, "MissionControlView");
const DiffReviewDialog = lazyNamed(() => import("@/components/DiffReviewDialog"), "DiffReviewDialog");
const EvolutionModal = lazyNamed(() => import("@/components/EvolutionModal"), "EvolutionModal");
const OnboardingWizard = lazyNamed(() => import("@/components/OnboardingWizard"), "OnboardingWizard");
const GlobalRecipeGallery = lazyNamed(
  () => import("@/components/RecipeGallery"),
  "GlobalRecipeGallery"
);
const WorkspaceModals = lazyNamed(() => import("@/components/Modals"), "WorkspaceModals");
const CommandPalette = lazyNamed(() => import("@/components/CommandPalette"), "CommandPalette");
const DevicesDialog = lazyNamed(() => import("@/components/DevicesDialog"), "DevicesDialog");
const ChannelsDialog = lazyNamed(() => import("@/components/ChannelsDialog"), "ChannelsDialog");
const SendToChannelDialog = lazyNamed(
  () => import("@/components/SendToChannelDialog"),
  "SendToChannelDialog"
);
const IdentityDialog = lazyNamed(() => import("@/components/IdentityDialog"), "IdentityDialog");
const HubDialog = lazyNamed(() => import("@/components/HubDialog"), "HubDialog");
const ShortcutsDialog = lazyNamed(() => import("@/components/ShortcutsDialog"), "ShortcutsDialog");
const MaintenanceDialog = lazyNamed(
  () => import("@/components/MaintenanceDialog"),
  "MaintenanceDialog"
);

function WorkspaceShell() {
  const {
    activeView,
    mobileSidebarOpen,
    setMobileSidebarOpen,
    toast,
    dismissToast,
    diffReview,
    paletteOpen,
    evolutionOpen,
    onboardingOpen,
    recipesOpen,
    remote,
    channelsOpen,
    sendToChannelDraft,
    identityOpen,
    hub,
    shortcutsOpen,
    maintenance,
    remindDraft,
    createBotOpen,
    editingBot,
    searchOpen,
    goalModalOpen,
    loopModalOpen,
    createThreadModal,
    createRoomOpen,
    addHostOpen,
    editingHost,
    worktreeResult,
    rewindOpen,
    lightbox,
    confirmDialog,
  } = useHespa();
  // Any of the dialogs in `WorkspaceModals` (New/Edit Bot, thread, room, host, search,
  // goal, loop, worktree result, rewind, lightbox, confirm).
  const workspaceModalOpen =
    createBotOpen ||
    Boolean(editingBot) ||
    searchOpen ||
    goalModalOpen ||
    loopModalOpen ||
    createThreadModal.open ||
    createRoomOpen ||
    addHostOpen ||
    Boolean(editingHost) ||
    Boolean(worktreeResult) ||
    rewindOpen ||
    Boolean(lightbox) ||
    Boolean(confirmDialog);

  const [composerPrefill, setComposerPrefill] = useState<string | null>(null);

  useEffect(() => preloadLazyChunks(), []);

  return (
    <div className="flex h-full w-full overflow-hidden bg-background text-foreground">
      {/* Desktop Sidebar */}
      <aside
        aria-label="Workspace navigation"
        className="hidden h-full w-[260px] shrink-0 border-r border-sidebar-border lg:block"
      >
        <SidebarContent />
      </aside>

      {/* Mobile Sidebar Sheet */}
      <Sheet open={mobileSidebarOpen} onOpenChange={setMobileSidebarOpen}>
        <SheetContent side="left" hideClose className="w-[min(320px,88vw)] p-0">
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
              key={toast.text}
              className="hespa-toast flex min-h-10 max-w-full items-center gap-2.5 rounded-xl border border-border bg-popover py-1.5 pl-3 pr-1.5 text-sm text-popover-foreground shadow-lg"
            >
              {toast.ok ? (
                <CheckCircle2 aria-hidden className="h-4 w-4 shrink-0 text-success" />
              ) : (
                <AlertCircle aria-hidden className="h-4 w-4 shrink-0 text-destructive" />
              )}
              <span className="flex-1 text-pretty">{toast.text}</span>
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
                className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-subtle-foreground hover:bg-accent hover:text-foreground cursor-pointer"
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
        <Suspense fallback={<ViewFallback />}>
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
        </Suspense>
      </main>

      <InboxSheet />
      <MountWhen when={paletteOpen}>
        <CommandPalette />
      </MountWhen>
      <BackgroundTasksDialog />
      <MountWhen when={Boolean(diffReview)}>
        <DiffReviewDialog />
      </MountWhen>
      <MountWhen when={evolutionOpen}>
        <EvolutionModal />
      </MountWhen>
      <MountWhen when={onboardingOpen}>
        <OnboardingWizard />
      </MountWhen>
      <MountWhen when={recipesOpen}>
        <GlobalRecipeGallery />
      </MountWhen>
      <MountWhen when={remote.devicesOpen}>
        <DevicesDialog />
      </MountWhen>
      <MountWhen when={channelsOpen}>
        <ChannelsDialog />
      </MountWhen>
      <MountWhen when={sendToChannelDraft !== null}>
        <SendToChannelDialog />
      </MountWhen>
      <MountWhen when={identityOpen}>
        <IdentityDialog />
      </MountWhen>
      <MountWhen when={hub.hubOpen}>
        <HubDialog />
      </MountWhen>
      <MountWhen when={shortcutsOpen}>
        <ShortcutsDialog />
      </MountWhen>
      <ConfigIssuesDialog />
      <MountWhen when={maintenance.maintenanceOpen}>
        <MaintenanceDialog />
      </MountWhen>
      <MountWhen when={workspaceModalOpen}>
        <WorkspaceModals />
      </MountWhen>
      <MountWhen when={remindDraft !== null}>
        <RemindDialog />
      </MountWhen>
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
