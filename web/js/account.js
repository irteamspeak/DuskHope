// Signing in to voiceteam.ir, as the native app does it: we show a code, the user compares it on the site and agrees, and
// then the site gives us a token. All it opens are their own servers.
import { h, row, sheet, toast } from "./dom.js";
import { server as serverFace } from "./face.js";
import { tr } from "./i18n.js";
import { load, save } from "./store.js";
import { VERSION } from "./version.js";

const API = new URL("../../api/app/", import.meta.url);
const EVERY_MS = 2_000;

export const token = () => load("token");

async function ask(path, { method = "GET", body } = {}) {
  const response = await fetch(new URL(path, API), {
    method,
    headers: { "x-duskhope-client": VERSION, ...(body && { "content-type": "application/json" }), ...(token() && { authorization: "Bearer " + token() }) },
    body: body && JSON.stringify(body),
    signal: AbortSignal.timeout(15_000),
    cache: "no-store",
  });
  return { status: response.status, ...(await response.json().catch(() => ({}))) };
}

export async function signOut() {
  await ask("token", { method: "DELETE" }).catch(() => {});
  save("token", null);
}

/** The servers they own. `pick(entry)` runs in the tap on one of them. */
export async function mine(pick) {
  if (!token()) return signIn(() => mine(pick));
  const list = h("div", {}, h("p", {}, tr("Loading…")));
  const box = sheet(tr("My servers"), list);
  const answer = await ask("servers").catch(() => ({}));
  if (answer.status === 401) {
    save("token", null);
    box.close();
    return signIn(() => mine(pick));
  }
  const servers = Array.isArray(answer.servers) ? answer.servers : null;
  list.replaceChildren(...(servers ?? []).map((s) => {
    const name = String(s.name).slice(0, 60);
    return h("button.row", { disabled: !s.running, onclick: () => { box.close(); pick({ server: String(s.id), name, own: true }); } },
      serverFace(name), h("span.grow.cut", { dir: "auto" }, name), !s.running && h("small", {}, tr("Off")));
  }), ...(servers?.length ? [] : [h("p", {}, servers ? tr("You have no servers on voiceteam.ir.") : tr("Could not reach voiceteam.ir. Check your internet connection."))]));
}

async function signIn(done) {
  const body = h("div", {}, h("p", {}, tr("Loading…")));
  const box = sheet(tr("Sign in with the browser"), body);
  const link = await ask("link", { method: "POST" }).catch(() => ({}));
  const say = (text) => body.replaceChildren(h("p", {}, text));
  if (!link.secret || !/^\/[\w/-]+\?code=[\w-]+$/.test(link.path ?? "")) return say(link.status === 429 ? tr("Too many attempts. Wait a few minutes, then try again.") : tr("Could not reach voiceteam.ir. Check your internet connection."));
  const open = h("a.pill.main", { href: link.path, target: "_blank", rel: "noopener" }, tr("Open voiceteam.ir"));
  body.replaceChildren(h("p", {}, tr("Sign in there, and check that it shows the same code:")), h("output.code", { dir: "ltr" }, link.code), open,
    h("p", {}, tr("Then come back here.")));
  let busy = false, timer;
  const stop = () => {
    clearInterval(timer);
    document.removeEventListener("visibilitychange", poll);
  };
  const poll = async () => {
    // While they are on the site, iPhone may stop us. We ask again as soon as they are back.
    if (busy || document.hidden || !box.open) return;
    busy = true;
    const answer = await ask("token", { method: "POST", body: { code: link.code, secret: link.secret } }).catch(() => ({}));
    busy = false;
    if (!box.open) return;
    if (typeof answer.token === "string") {
      save("token", answer.token);
      box.close();
      toast(tr("Signed in"));
      done();
    } else if (answer.status === 410) {
      stop();
      say(tr("The code has expired. Sign in again."));
    }
  };
  timer = setInterval(poll, EVERY_MS);
  document.addEventListener("visibilitychange", poll);
  box.addEventListener("close", stop);
}

/** For the settings. */
export const signedIn = (changed) => token() && row("sign_out", tr("Sign out of voiceteam.ir"), async () => {
  await signOut();
  changed();
});
