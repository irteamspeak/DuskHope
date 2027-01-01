// Keeps the app itself on the phone, so that it opens at once. Never what comes from the site or a server.
// The two lines below are made by tools/gen.py: another VERSION makes phones fetch all of it again.
// index.html asks for the others under v/VERSION/. Safari keeps files in memory when a page loads again, so at the same address
// an update would run with some of the old ones.
const VERSION = "9adb3beb06e7";
const FILES = ["index.html", "app.css", "manifest.webmanifest", "fonts/Vazirmatn.ttf", "icons/icon-192.png", "icons/icon-512.png", "icons/maskable-512.png", "icons/touch-180.png", "js/account.js", "js/api.js", "js/call.js", "js/channels.js", "js/chat.js", "js/dom.js", "js/engine.js", "js/fa.js", "js/face.js", "js/i18n.js", "js/icons.js", "js/main.js", "js/manage.js", "js/parts.js", "js/store.js", "js/version.js", "js/words.js", "worklets/capture.js", "worklets/jitter.js", "worklets/playback.js"];

const ours = "duskhope-" + VERSION;

self.addEventListener("install", (e) => e.waitUntil(caches.open(ours).then((c) => Promise.all(FILES.map(async (f) => {
  // With the version in the address, so that nothing on the way answers with an older file.
  const r = await fetch(f + "?" + VERSION, { cache: "reload" });
  if (!r.ok || r.redirected) throw new Error(f + ": " + r.status);
  await c.put(f, r);
})))));
self.addEventListener("activate", (e) => e.waitUntil((async () => {
  for (const name of await caches.keys()) if (name.startsWith("duskhope-") && name !== ours) await caches.delete(name);
  await self.clients.claim();
})()));
self.addEventListener("message", (e) => e.data === "now" && self.skipWaiting());
self.addEventListener("fetch", (e) => {
  const url = new URL(e.request.url);
  if (e.request.method !== "GET" || !url.href.startsWith(self.registration.scope)) return;
  const wanted = e.request.mode === "navigate" ? "index.html" : self.registration.scope + url.href.slice(self.registration.scope.length).replace(/^v\/\w+\//, "").replace(/[?#].*/s, "");
  e.respondWith(caches.open(ours).then(async (c) => (await c.match(wanted)) ?? fetch(e.request)));
});
