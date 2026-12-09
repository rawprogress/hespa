import { useCallback, useRef, useState } from "react";
import type { ClientFrame, InstallMethod, UpdatePhase, UpdateStatus } from "./types";

type SendFrame = (frame: ClientFrame, opts?: { silent?: boolean }) => boolean;

/** Self-update slice of the Hespa store (state + actions + frame handlers). */
export interface SelfUpdateState {
  /** Latest `update_status` snapshot from the daemon (null until received). */
  updateStatus: UpdateStatus | null;
  updatesOpen: boolean;
  setUpdatesOpen: (open: boolean) => void;
  /** Set when the daemon reconnected with a different version than the one that served this page. */
  daemonUpdatedTo: string | null;
  /** True when `daemonUpdatedTo` is older than the version that served this page (rollback). */
  daemonDowngraded: boolean;
  checkForUpdate: () => void;
  applyUpdate: () => void;
  setAutoUpdate: (enabled: boolean) => void;
  ackUpdateNotes: () => void;
  reloadForUpdate: () => void;
}

export interface SelfUpdateInternals extends SelfUpdateState {
  /** Feed every `update_status` server frame. */
  handleUpdateFrame: (msg: Record<string, unknown>) => void;
  /** Feed the daemon version from every `hello_ack` (first value = version that served this page). */
  noteDaemonVersion: (version: unknown) => void;
}

export function normalizeVersion(v: string | null | undefined): string {
  return (v ?? "").trim().replace(/^v/i, "");
}

/** Semver-ish comparison: numeric core, a pre-release sorts before its release. */
export function compareVersions(a: string, b: string): number {
  const parse = (v: string) => {
    const [core, pre = ""] = normalizeVersion(v).split("+")[0].split(/-(.*)/s);
    return { nums: core.split(".").map((x) => Number.parseInt(x, 10) || 0), pre };
  };
  const pa = parse(a);
  const pb = parse(b);
  for (let i = 0; i < Math.max(pa.nums.length, pb.nums.length); i++) {
    const d = (pa.nums[i] ?? 0) - (pb.nums[i] ?? 0);
    if (d !== 0) return d < 0 ? -1 : 1;
  }
  if (pa.pre === pb.pre) return 0;
  if (!pa.pre) return 1;
  if (!pb.pre) return -1;
  return pa.pre < pb.pre ? -1 : 1;
}

export function displayVersion(v: string | null | undefined): string {
  const n = normalizeVersion(v);
  return n ? `v${n}` : "";
}

export const UPDATE_PHASE_LABELS: Record<UpdatePhase, string> = {
  disabled: "Update checks disabled",
  idle: "Not checked yet",
  checking: "Checking for updates…",
  up_to_date: "Up to date",
  available: "Update available",
  downloading: "Downloading update…",
  ready: "Update ready to install",
  waiting_for_idle: "Waiting for running agents to finish…",
  applying: "Installing update…",
  error: "Update failed",
};

export const INSTALL_METHOD_LABELS: Record<InstallMethod, string> = {
  standalone: "Standalone binary",
  cargo: "cargo install",
  homebrew: "Homebrew",
  dev: "Development build",
  read_only: "Read-only location",
};

export const INSTALL_METHOD_HINTS: Record<InstallMethod, string> = {
  standalone: "Hespa can replace its own binary.",
  cargo: "This binary is managed by cargo. Update it with cargo so its install record stays consistent.",
  homebrew: "This binary is managed by Homebrew. Update it with brew so the package stays consistent.",
  dev: "This is a development build. Pull and rebuild from source to update.",
  read_only: "The binary lives in a location Hespa cannot write to. Update it with the tool that installed it.",
};

export function isUpdateBusy(phase: UpdatePhase | undefined): boolean {
  return (
    phase === "checking" ||
    phase === "downloading" ||
    phase === "waiting_for_idle" ||
    phase === "applying"
  );
}

/** True when a newer release than the running daemon is known. */
export function hasNewerRelease(status: UpdateStatus | null): boolean {
  if (!status?.latest_version) return false;
  return normalizeVersion(status.latest_version) !== normalizeVersion(status.current_version);
}

function parseUpdateStatus(msg: Record<string, unknown>): UpdateStatus | null {
  // Accept both `{ type, status: {...} }` and a flattened `{ type, ...status }` frame.
  const raw =
    msg.status && typeof msg.status === "object"
      ? (msg.status as Record<string, unknown>)
      : msg;
  if (typeof raw.current_version !== "string") return null;
  // Mirror serde defaults of `hespa_proto::UpdateStatus` for minimal payloads.
  return {
    phase: "idle",
    install_method: "standalone",
    auto_update: false,
    can_self_update: false,
    ...(raw as Partial<UpdateStatus>),
  } as UpdateStatus;
}

const RELOAD_GUARD_MS = 1500;

/**
 * Reloads the page so the browser picks up the assets embedded in the new daemon binary.
 * Drops the service-worker shell cache and asks the worker to re-check `sw.js` first, so a
 * new daemon version can never be stuck behind a stale offline cache.
 */
export async function reloadWithFreshAssets(): Promise<void> {
  const refresh = (async () => {
    try {
      if ("serviceWorker" in navigator) {
        const reg = await navigator.serviceWorker.getRegistration();
        await reg?.update();
      }
    } catch {
      // ignore: registration may be unavailable (private mode, insecure origin)
    }
    try {
      if ("caches" in window) {
        const keys = await window.caches.keys();
        await Promise.all(
          keys.filter((k) => k.startsWith("hespa-pwa-shell")).map((k) => window.caches.delete(k))
        );
      }
    } catch {
      // ignore: CacheStorage may be unavailable
    }
  })();
  await Promise.race([
    refresh,
    new Promise<void>((resolve) => window.setTimeout(resolve, RELOAD_GUARD_MS)),
  ]);
  window.location.reload();
}

export function useSelfUpdate(sendFrame: SendFrame): SelfUpdateInternals {
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus | null>(null);
  const [updatesOpen, setUpdatesOpenState] = useState(false);
  const [daemonUpdatedTo, setDaemonUpdatedTo] = useState<string | null>(null);
  const [daemonDowngraded, setDaemonDowngraded] = useState(false);
  const servedByVersionRef = useRef<string | null>(null);
  const sendFrameRef = useRef(sendFrame);
  sendFrameRef.current = sendFrame;

  const handleUpdateFrame = useCallback((msg: Record<string, unknown>) => {
    const status = parseUpdateStatus(msg);
    if (status) setUpdateStatus(status);
  }, []);

  const noteDaemonVersion = useCallback((version: unknown) => {
    if (typeof version !== "string" || !version.trim()) return;
    const v = normalizeVersion(version);
    if (servedByVersionRef.current === null) {
      servedByVersionRef.current = v;
      return;
    }
    const changed = v !== servedByVersionRef.current;
    setDaemonUpdatedTo(changed ? v : null);
    setDaemonDowngraded(changed && compareVersions(v, servedByVersionRef.current) < 0);
  }, []);

  const setUpdatesOpen = useCallback((open: boolean) => {
    setUpdatesOpenState(open);
  }, []);

  const checkForUpdate = useCallback(() => {
    if (sendFrameRef.current({ type: "check_for_update" })) {
      setUpdateStatus((s) => (s ? { ...s, phase: "checking", error: null } : s));
    }
  }, []);

  const applyUpdate = useCallback(() => {
    sendFrameRef.current({ type: "apply_update" });
  }, []);

  const setAutoUpdate = useCallback((enabled: boolean) => {
    if (sendFrameRef.current({ type: "set_auto_update", enabled })) {
      setUpdateStatus((s) => (s ? { ...s, auto_update: enabled } : s));
    }
  }, []);

  const ackUpdateNotes = useCallback(() => {
    sendFrameRef.current({ type: "ack_update_notes" }, { silent: true });
    setUpdateStatus((s) => (s ? { ...s, just_updated: null } : s));
  }, []);

  const reloadForUpdate = useCallback(() => {
    void reloadWithFreshAssets();
  }, []);

  return {
    updateStatus,
    updatesOpen,
    setUpdatesOpen,
    daemonUpdatedTo,
    daemonDowngraded,
    checkForUpdate,
    applyUpdate,
    setAutoUpdate,
    ackUpdateNotes,
    reloadForUpdate,
    handleUpdateFrame,
    noteDaemonVersion,
  };
}
