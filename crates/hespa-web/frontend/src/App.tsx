import { useCallback, useEffect, useMemo, useState } from "react";
import { AlertCircle, CheckCircle2, X } from "lucide-react";
import { AuthGate } from "@/components/AuthGate";
import { BackgroundTasksDialog } from "@/components/BackgroundTasks";
import { ConfigIssuesDialog } from "@/components/ConfigIssuesDialog";
import { Composer } from "@/components/Composer";
import { InboxSheet } from "@/components/InboxSheet";
import { SidebarContent } from "@/components/Sidebar";
import { EdgePanel, PanelControls, PanelScrim, PanelsProvider } from "@/components/shell/EdgePanels";
import { RightPanelContent } from "@/components/shell/RightPanel";
import { Timeline } from "@/components/Timeline";
import { Topbar } from "@/components/Topbar";
import { ConnectionBanner } from "@/components/ConnectionBanner";
import {
  UpdateReloadNotice,
  UpdatesDialog,
  WhatsNewDialog,
} from "@/components/UpdateUI";
import { Button } from "@/components/ui/button";
import { TooltipLayer } from "@/components/ui/TooltipLayer";
import type { Side } from "@/lib/panels";
import { useExitList } from "@/lib/motion";
import { cn } from "@/lib/utils";
import { HespaProvider, useHespa } from "@/lib/store";
import { VIEW_TITLES, isWideView } from "@/lib/views";
import { lazyNamed, preloadLazyChunks } from "@/lib/lazy";
import { MountWhen } from "@/components/Deferred";

// Dialogs closed on startup load as separate chunks (workspace areas: shell/RightPanel.tsx).
const RemindDialog = lazyNamed(() => import("@/components/views/AutomationViews"), "RemindDialog");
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

const toastKey = (t: { text: string }) => t.text;

function WorkspaceShell() {
  const {
    activeView,
    setActiveView,
    navPanelOpen,
    setNavPanelOpen,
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
  // The outgoing toast slides away while a replacement springs in.
  const toastItems = useMemo(() => (toast ? [toast] : []), [toast]);
  const toastList = useExitList(toastItems, toastKey, 160);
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
  // The session inspector (right panel without an area). An open area keeps it open.
  const [inspectorOpen, setInspectorOpen] = useState(false);
  const area = activeView === "chat" ? null : activeView;

  const onPanelOpenChange = useCallback(
    (side: Side, open: boolean) => {
      if (side === "left") {
        setNavPanelOpen(open);
        return;
      }
      setInspectorOpen(open);
      // Closing the right panel closes the area shown in it.
      if (!open && area) setActiveView("chat");
    },
    [area, setActiveView, setNavPanelOpen]
  );

  const rightOpen = inspectorOpen || area !== null;
  const panelOpen = useMemo(() => ({ left: navPanelOpen, right: rightOpen }), [navPanelOpen, rightOpen]);

  useEffect(() => preloadLazyChunks(), []);
  // First paint only: the shell settles in once (see `.hespa-boot` in index.css).
  const [booting, setBooting] = useState(true);
  useEffect(() => {
    const t = window.setTimeout(() => setBooting(false), 700);
    return () => window.clearTimeout(t);
  }, []);

  return (
    <PanelsProvider
      open={panelOpen}
      onOpenChange={onPanelOpenChange}
      rightArea={area}
      wideArea={isWideView(activeView)}
    >
      <div className={cn("flex h-full w-full overflow-hidden bg-background text-foreground", booting && "hespa-boot")}>
        {/* Navigation: floats in from the left, or docked when pinned */}
        <EdgePanel side="left" label="Workspace navigation">
          <SidebarContent controls={<PanelControls side="left" />} />
        </EdgePanel>

        {/* The chat stays in the middle; everything else opens in a panel beside it */}
        <main id="hespa-main" className="relative flex min-w-0 flex-1 flex-col overflow-hidden">
          <Topbar />
          <ConnectionBanner />

          {/* Toast Stack: persistent reload notice + transient toast, inside the chat column
              (never over a docked panel). Mobile: top, below the topbar (clear of the composer
              and keyboard); desktop: bottom-right, above the composer. */}
          <div className="pointer-events-none absolute inset-x-[max(1rem,env(safe-area-inset-left))] top-[calc(3.5rem+env(safe-area-inset-top))] z-[60] flex flex-col items-center gap-2 lg:inset-x-auto lg:right-[max(1.5rem,env(safe-area-inset-right))] lg:top-auto lg:bottom-[calc(8.5rem+env(safe-area-inset-bottom))] lg:w-max lg:max-w-[420px] lg:items-end [&>*]:pointer-events-auto">
            <UpdateReloadNotice />
            {toastList.map(({ key, item: toast, leaving }) => (
              <div
                role="status"
                aria-live={leaving ? "off" : "polite"}
                key={key}
                data-leaving={leaving || undefined}
                inert={leaving || undefined}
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
            ))}
          </div>

          <Timeline onPrefillComposer={setComposerPrefill} />
          <Composer prefill={composerPrefill} onPrefillConsumed={() => setComposerPrefill(null)} />
        </main>

        {/* Session inspector, or the open workspace area */}
        <EdgePanel side="right" label={area ? VIEW_TITLES[area] : "Session"}>
          <RightPanelContent />
        </EdgePanel>
        <PanelScrim />

        <TooltipLayer />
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
    </PanelsProvider>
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
