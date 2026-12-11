// Network-first shell cache. The daemon embeds these assets in its binary, so after a
// self-update the network copy is always authoritative; the cache is only an offline
// fallback. Bump the suffix whenever the caching strategy changes.
//
// Lazily loaded views and dialogs live in content-hashed `/chunks/*.js` files. The daemon
// prepends their list (`const PRECACHE_CHUNKS = [...]`) when it serves this file, so a
// build with new chunks changes `sw.js`, and the new worker precaches every chunk at
// install: the whole app keeps working offline, not only the views opened before.
const CACHE_NAME = "hespa-pwa-shell-v4";
const CHUNK_URLS = typeof PRECACHE_CHUNKS !== "undefined" ? PRECACHE_CHUNKS : [];
const SHELL_URLS = ["/", "/app.css", "/app.js", "/manifest.webmanifest"];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) => cache.addAll([...SHELL_URLS, ...CHUNK_URLS]))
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
      // Drop chunks of earlier builds (hashed names the current app no longer loads).
      .then(() => caches.open(CACHE_NAME))
      .then((cache) =>
        cache.keys().then((reqs) =>
          Promise.all(
            reqs
              .filter((r) => {
                const p = new URL(r.url).pathname;
                return p.startsWith("/chunks/") && !CHUNK_URLS.includes(p);
              })
              .map((r) => cache.delete(r))
          )
        )
      )
      .catch(() => {})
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
    url.pathname.startsWith("/auth/") ||
    url.pathname.startsWith("/push/") ||
    url.pathname === "/health" ||
    url.pathname === "/sw.js"
  ) {
    return;
  }

  // Hashed chunks never change: cache first, then the network (and remember it).
  if (url.pathname.startsWith("/chunks/")) {
    event.respondWith(
      caches.match(req).then(
        (cached) =>
          cached ||
          fetch(req).then((resp) => {
            if (resp && resp.ok && resp.type === "basic") {
              const clone = resp.clone();
              caches
                .open(CACHE_NAME)
                .then((cache) => cache.put(req, clone))
                .catch(() => {});
            }
            return resp;
          })
      )
    );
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

// ---------------------------------------------------------------------------
// Web Push: the daemon sends an end-to-end encrypted JSON payload through the browser
// vendor's push service (see `build_web_push_payload` in hespa-daemon/src/notify.rs):
// { v, kind, title, body, tag, url, session_id, silent, urgent, priority, require_interaction,
//   actions: [{ action, title, token }], ts }   (priority: min|low|normal|high|urgent)
// Allow / Deny buttons carry single-use, short-lived action tokens (never the daemon token).
// ---------------------------------------------------------------------------

function parsePush(event) {
  if (!event.data) return null;
  try {
    return event.data.json();
  } catch {
    try {
      return { title: "Hespa", body: event.data.text() };
    } catch {
      return null;
    }
  }
}

self.addEventListener("push", (event) => {
  const msg = parsePush(event) || { title: "Hespa", body: "" };
  const actions = Array.isArray(msg.actions) ? msg.actions.filter((a) => a && a.token) : [];
  const isPrompt = actions.length > 0;
  const options = {
    body: msg.body || "",
    tag: msg.tag || undefined,
    renotify: Boolean(msg.tag) && (isPrompt || msg.kind === "question" || msg.kind === "plan"),
    silent: Boolean(msg.silent),
    requireInteraction: Boolean(msg.urgent) && !msg.silent,
    icon: "/icons/icon-192.png",
    badge: "/icons/badge-96.png",
    timestamp: typeof msg.ts === "number" ? msg.ts : Date.now(),
    data: {
      url: typeof msg.url === "string" && msg.url.startsWith("/") ? msg.url : "/",
      kind: msg.kind || null,
      actions: Object.fromEntries(actions.map((a) => [a.action, a.token])),
    },
    actions: actions.map((a) => ({ action: a.action, title: a.title || a.action })),
  };
  event.waitUntil(self.registration.showNotification(msg.title || "Hespa", options));
});

async function openApp(url) {
  const target = new URL(url || "/", self.location.origin).href;
  const windows = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
  const same = windows.find((c) => new URL(c.url).origin === self.location.origin);
  if (same) {
    // Let the running app switch sessions without a reload.
    same.postMessage({ type: "hespa:navigate", url: target });
    try {
      return await same.focus();
    } catch {
      return same;
    }
  }
  return self.clients.openWindow(target);
}

async function answerPrompt(token, data) {
  try {
    const resp = await fetch(`/push/action/${encodeURIComponent(token)}`, {
      method: "POST",
      credentials: "omit",
      cache: "no-store",
    });
    if (resp.ok) return;
    let message = "The prompt could not be answered from the notification.";
    try {
      const body = await resp.json();
      if (body && body.message) message = body.message;
    } catch {
      // non-JSON error
    }
    await self.registration.showNotification("Hespa", {
      body: `${message} Open Hespa to answer it.`,
      tag: "hespa-action-error",
      icon: "/icons/icon-192.png",
      badge: "/icons/badge-96.png",
      data: { url: data.url, actions: {} },
    });
  } catch {
    // Offline or daemon unreachable: open the app instead.
    await openApp(data.url);
  }
}

self.addEventListener("notificationclick", (event) => {
  const data = event.notification.data || { url: "/", actions: {} };
  event.notification.close();
  const token = event.action && data.actions ? data.actions[event.action] : null;
  if (token) {
    event.waitUntil(answerPrompt(token, data));
    return;
  }
  event.waitUntil(openApp(data.url));
});

function urlBase64ToUint8Array(base64) {
  const padding = "=".repeat((4 - (base64.length % 4)) % 4);
  const raw = atob((base64 + padding).replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(raw, (c) => c.charCodeAt(0));
}

// The push service rotated or dropped the subscription: re-subscribe and tell the daemon.
self.addEventListener("pushsubscriptionchange", (event) => {
  event.waitUntil(
    (async () => {
      try {
        const cfgResp = await fetch("/push/config", { credentials: "same-origin", cache: "no-store" });
        if (!cfgResp.ok) return;
        const cfg = await cfgResp.json();
        if (!cfg.enabled || !cfg.public_key) return;
        const sub = await self.registration.pushManager.subscribe({
          userVisibleOnly: true,
          applicationServerKey: urlBase64ToUint8Array(cfg.public_key),
        });
        const json = sub.toJSON();
        await fetch("/push/subscribe", {
          method: "POST",
          credentials: "same-origin",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ endpoint: json.endpoint, keys: json.keys }),
        });
        if (event.oldSubscription && event.oldSubscription.endpoint !== json.endpoint) {
          await fetch("/push/unsubscribe", {
            method: "POST",
            credentials: "same-origin",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ endpoint: event.oldSubscription.endpoint }),
          });
        }
      } catch {
        // best effort; the user can re-enable notifications in Devices & notifications
      }
    })()
  );
});
