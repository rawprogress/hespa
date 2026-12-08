const CACHE_NAME = "hespa-pwa-shell-v1";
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

  event.respondWith(
    fetch(req)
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
