import { type FormEvent, type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { KeyRound, LoaderCircle, RefreshCw, TriangleAlert } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  AuthRequestError,
  fetchAuthStatus,
  formatPairingCode,
  normalizePairingCode,
  pairWithCode,
} from "@/lib/remote";
import { AUTH_LOST_EVENT, stripUrlParam } from "@/lib/store";

type SignInReason =
  | "required"
  | "invalid_token"
  | "pair_failed"
  | "signed_out";

type GateState =
  | { kind: "checking" }
  | { kind: "ready" }
  | { kind: "signin"; reason: SignInReason; detail?: string };

const REASON_TEXT: Record<SignInReason, { title: string; body: string }> = {
  required: {
    title: "Sign in to Hespa",
    body: "This browser is not signed in to the Hespa daemon yet.",
  },
  invalid_token: {
    title: "This sign-in link does not work",
    body: "The token in the link is wrong or out of date (the daemon token changes when it is rotated).",
  },
  pair_failed: {
    title: "Pairing failed",
    body: "The pairing code was not accepted.",
  },
  signed_out: {
    title: "Signed out",
    body: "This device was signed out or its session expired.",
  },
};

function HespaMark() {
  return (
    <svg viewBox="0 0 64 64" className="h-10 w-10" aria-hidden="true">
      <rect width="64" height="64" rx="14" className="fill-foreground/5" />
      <rect
        x="4"
        y="4"
        width="56"
        height="56"
        rx="10"
        className="fill-card stroke-border"
        strokeWidth="2"
      />
      <path
        d="M20 18v28M44 18v28M20 32h24"
        className="stroke-foreground"
        strokeWidth="5.5"
        strokeLinecap="round"
        fill="none"
      />
    </svg>
  );
}

function SignInScreen({
  reason,
  detail,
  onSignedIn,
  onRetry,
}: {
  reason: SignInReason;
  detail?: string;
  onSignedIn: () => void;
  onRetry: () => void;
}) {
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const text = REASON_TEXT[reason];

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const normalized = normalizePairingCode(code);
    if (normalized.length < 8) {
      setError("Enter the 8-character code shown next to the QR code.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await pairWithCode(normalized);
      onSignedIn();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Pairing failed.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex min-h-full w-full items-center justify-center bg-background px-5 pb-[max(1.5rem,env(safe-area-inset-bottom))] pt-[max(1.5rem,env(safe-area-inset-top))] text-foreground">
      <div className="w-full max-w-sm">
        <div className="mb-6 flex items-center gap-3">
          <HespaMark />
          <div>
            <h1 className="text-base font-semibold tracking-tight">{text.title}</h1>
            <p className="text-xs text-muted-foreground">Hespa Web</p>
          </div>
        </div>

        {(reason !== "required" || detail) && (
          <div
            role="alert"
            className="mb-5 flex gap-2.5 rounded-lg border border-border bg-card px-3 py-2.5 text-[13px]"
          >
            <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-amber-500" />
            <div className="space-y-1">
              <p>{text.body}</p>
              {detail && <p className="text-muted-foreground">{detail}</p>}
            </div>
          </div>
        )}

        <ol className="mb-5 space-y-2.5 text-[13px] leading-relaxed text-muted-foreground">
          <li>
            <span className="font-medium text-foreground">1.</span> On the computer running Hespa,
            run <code className="rounded bg-muted px-1 py-0.5 font-mono text-[12px] text-foreground">hespa pair</code>{" "}
            — or open <span className="text-foreground">Devices &amp; notifications</span> in the
            TUI or in a signed-in browser.
          </li>
          <li>
            <span className="font-medium text-foreground">2.</span> Scan the QR code with this
            device's camera, or type the code below. Codes work once and expire after a few
            minutes.
          </li>
        </ol>

        <form onSubmit={submit} className="space-y-3">
          <label htmlFor="pair-code" className="block text-xs font-medium text-muted-foreground">
            Pairing code
          </label>
          <input
            id="pair-code"
            value={code}
            onChange={(e) => setCode(formatPairingCode(e.target.value).slice(0, 9))}
            placeholder="XXXX-XXXX"
            inputMode="text"
            autoCapitalize="characters"
            autoComplete="one-time-code"
            autoCorrect="off"
            spellCheck={false}
            enterKeyHint="go"
            className="h-11 w-full rounded-md border border-input bg-background px-3 text-center font-mono text-base tracking-[0.2em] outline-none focus-visible:ring-2 focus-visible:ring-ring"
          />
          {error && (
            <p role="alert" className="text-xs text-destructive">
              {error}
            </p>
          )}
          <Button type="submit" variant="default" className="h-10 w-full" disabled={busy}>
            {busy ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <KeyRound className="h-4 w-4" />}
            Pair this device
          </Button>
        </form>

        <div className="mt-6 flex items-center justify-between border-t border-border pt-4 text-xs text-muted-foreground">
          <span>Opened a link with a token? It signs in by itself.</span>
          <Button variant="ghost" size="sm" onClick={onRetry}>
            <RefreshCw className="h-3.5 w-3.5" />
            Retry
          </Button>
        </div>
      </div>
    </div>
  );
}

/**
 * Signs this browser in before the workspace mounts: redeems `?pair=` codes, explains
 * `?auth_error=` redirects from the daemon, and shows a sign-in screen whenever the daemon
 * requires auth and the `hespa_session` cookie is missing, expired, or revoked.
 */
export function AuthGate({ children }: { children: ReactNode }) {
  const [state, setState] = useState<GateState>({ kind: "checking" });
  const started = useRef(false);

  const check = useCallback(async (fallback?: { reason: SignInReason; detail?: string }) => {
    const status = await fetchAuthStatus();
    // Daemon unreachable (offline PWA, restarting daemon): let the workspace reconnect.
    if (!status || !status.auth_required || status.authenticated) {
      setState({ kind: "ready" });
      return;
    }
    setState({ kind: "signin", reason: fallback?.reason ?? "required", detail: fallback?.detail });
  }, []);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    const params = new URLSearchParams(window.location.search);
    const pair = params.get("pair");
    const authError = params.get("auth_error");
    stripUrlParam("pair", "auth_error", "token");
    void (async () => {
      if (pair) {
        try {
          await pairWithCode(pair);
          setState({ kind: "ready" });
          return;
        } catch (err) {
          const detail =
            err instanceof AuthRequestError || err instanceof Error ? err.message : undefined;
          await check({ reason: "pair_failed", detail });
          return;
        }
      }
      if (authError) {
        await check({ reason: "invalid_token" });
        return;
      }
      await check();
    })();
  }, [check]);

  useEffect(() => {
    const onLost = () => setState({ kind: "signin", reason: "signed_out" });
    window.addEventListener(AUTH_LOST_EVENT, onLost);
    return () => window.removeEventListener(AUTH_LOST_EVENT, onLost);
  }, []);

  if (state.kind === "checking") {
    return (
      <div className="flex h-full w-full items-center justify-center bg-background text-muted-foreground">
        <LoaderCircle className="h-5 w-5 animate-spin" aria-label="Loading" />
      </div>
    );
  }
  if (state.kind === "signin") {
    return (
      <SignInScreen
        reason={state.reason}
        detail={state.detail}
        onSignedIn={() => setState({ kind: "ready" })}
        onRetry={() => {
          setState({ kind: "checking" });
          void check();
        }}
      />
    );
  }
  return <>{children}</>;
}
