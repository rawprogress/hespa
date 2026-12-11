// Route- and dialog-level code splitting. Views other than the chat and dialogs that are
// closed on startup load as separate chunks (`/chunks/*.js`, served by the daemon with
// immutable caching and precached by the service worker for offline use).
import { lazy, type ComponentType } from "react";

type Loader<M> = () => Promise<M>;

const loaders: Loader<unknown>[] = [];

/** `React.lazy` for a named export; the loader is also remembered for `preloadLazyChunks`. */
export function lazyNamed<M, K extends keyof M>(load: Loader<M>, name: K) {
  loaders.push(load);
  return lazy(async () => {
    const mod = await load();
    return { default: mod[name] as ComponentType };
  });
}

/** Fetches every lazy chunk once the app is idle, so views and dialogs open instantly. */
export function preloadLazyChunks(): () => void {
  const run = () => {
    for (const load of loaders) load().catch(() => {});
  };
  const w = window as Window & {
    requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number;
    cancelIdleCallback?: (id: number) => void;
  };
  if (w.requestIdleCallback && w.cancelIdleCallback) {
    const id = w.requestIdleCallback(run, { timeout: 4000 });
    return () => w.cancelIdleCallback?.(id);
  }
  const id = window.setTimeout(run, 1500);
  return () => window.clearTimeout(id);
}
