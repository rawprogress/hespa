// Network-first shell cache. The daemon embeds these assets in its binary, so after a
// self-update the network copy is always authoritative; the cache is only an offline
// fallback. Bump the suffix whenever the caching strategy changes.
const CACHE_NAME = "hespa-pwa-shell-v2";
const SHELL_URLS = ["/", "/app.css", "/app.js", "/manifest.webmanifest"];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) => cache.addAll(SHELL_URLS))
      .then(() => self.skipWaiting())
      .catch(() => self.skipWaiting())
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(keys.filter((k) => k !== CACHE_NAME).map((k) => caches.delete(k)))
      )
      .then(() => self.clients.claim())
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;

  // Never intercept dynamic daemon/API/media routes.
  if (
    url.pathname.startsWith("/ws") ||
    url.pathname.startsWith("/upload") ||
    url.pathname.startsWith("/deliverables/") ||
    url.pathname.startsWith("/mcp") ||
    url.pathname.startsWith("/hooks/") ||
    url.pathname === "/health" ||
    url.pathname === "/sw.js"
  ) {
    return;
  }

  const isShell =
    req.mode === "navigate" || SHELL_URLS.includes(url.pathname);
  if (!isShell) return;

  // Always revalidate with the daemon (ETag / no-cache) so a freshly updated daemon can
  // never be shadowed by a stale HTTP or service-worker cache entry.
  const fresh = req.mode === "navigate" ? fetch(req) : fetch(req, { cache: "no-cache" });

  event.respondWith(
    fresh
      .then((resp) => {
        if (resp && resp.ok && resp.type === "basic") {
          const clone = resp.clone();
          caches
            .open(CACHE_NAME)
            .then((cache) => cache.put(req.mode === "navigate" ? "/" : req, clone))
            .catch(() => {});
        }
        return resp;
      })
      .catch(() =>
        caches
          .match(req.mode === "navigate" ? "/" : req)
          .then((cached) => cached || Response.error())
      )
  );
});
