import { useEffect, useState } from "react";
import { WifiOff } from "lucide-react";
import { useHespa } from "@/lib/store";

/** How long the first connection may take before the banner shows (avoids a flash on load). */
const FIRST_CONNECT_GRACE_MS = 2500;

/**
 * Thin banner under the top bar while the WebSocket to the daemon is down. Views keep
 * their last data, but nothing can be sent until the socket is back.
 */
export function ConnectionBanner() {
  const { connected } = useHespa();
  const [everConnected, setEverConnected] = useState(false);
  const [graceOver, setGraceOver] = useState(false);

  useEffect(() => {
    if (connected) setEverConnected(true);
  }, [connected]);

  useEffect(() => {
    const t = window.setTimeout(() => setGraceOver(true), FIRST_CONNECT_GRACE_MS);
    return () => window.clearTimeout(t);
  }, []);

  if (connected || (!everConnected && !graceOver)) return null;
  return (
    <div
      role="status"
      aria-live="polite"
      className="flex shrink-0 items-center justify-center gap-2 border-b border-amber-500/30 bg-amber-500/10 px-4 py-1.5 text-center text-xs text-amber-700 dark:text-amber-400"
    >
      <WifiOff aria-hidden className="h-3.5 w-3.5 shrink-0" />
      <span>
        {everConnected ? "Lost the connection to the Hespa daemon" : "Can't reach the Hespa daemon"}
        {" — reconnecting…"}
        <span className="hidden sm:inline"> Actions are unavailable until it is back.</span>
      </span>
    </div>
  );
}
