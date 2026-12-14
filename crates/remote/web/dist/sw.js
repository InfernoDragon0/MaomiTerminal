// Offline shell: keeps the page's own files so the home-screen app opens while the desktop is away, then shows
// "Could not reach the desktop". Network first, so a new app version shows as soon as the desktop answers.
// Only the files in SHELL pass through here: /api, /ws and everything else go straight to the network.
const CACHE = "maomi-shell-v1";
const SHELL = [
  "/",
  "/assets/app.js",
  "/assets/app.css",
  "/assets/manifest.webmanifest",
  "/assets/icon-192.png",
  "/assets/apple-touch-icon.png",
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((cache) => cache.addAll(SHELL))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  const url = new URL(req.url);
  if (req.method !== "GET" || url.origin !== self.location.origin || !SHELL.includes(url.pathname)) return;
  const key = url.pathname;
  event.respondWith(
    fetch(req)
      .then((res) => {
        // Refusals (403 from another Tailscale account, 404) are never kept.
        if (res.ok) {
          const copy = res.clone();
          event.waitUntil(caches.open(CACHE).then((cache) => cache.put(key, copy)));
        }
        return res;
      })
      .catch(() => caches.match(key).then((hit) => hit ?? Response.error())),
  );
});
