import { mine, signedIn, token } from "./account.js";
import { parse, ticket } from "./api.js";
import { WORKER, choice, field, h, icon, row, sheet, toast, toggle } from "./dom.js";
import { Call } from "./call.js";
import { unsupported } from "./engine.js";
import { logo, own, server as serverFace } from "./face.js";
import { lang, setLanguage, tr } from "./i18n.js";
import { load, save } from "./store.js";
import { VERSION } from "./version.js";
import { why } from "./words.js";

const settings = { look: "dark", lang: "system", mode: "vad", threshold: 0.02, sounds: true, ...load("settings", {}) };
let servers = load("servers", []);
let call = null;
let home = null;
/** Only as long as the app is open. */
const passwords = new Map();
/** For tests on this computer: a beep in place of the microphone. */
const tone = ["localhost", "127.0.0.1"].includes(location.hostname) && new URLSearchParams(location.search).has("tone");

function set(change) {
  Object.assign(settings, change);
  save("settings", settings);
  document.documentElement.dataset.look = settings.look;
  call?.use(settings);
}

function keepServers(list) {
  servers = list;
  save("servers", servers);
  drawHome();
}

// ───────────────────────── home ─────────────────────────

function drawHome() {
  if (call) return;
  const name = load("name");
  const now = name ? homeScreen(name) : firstScreen();
  home?.remove();
  home = now;
  document.body.prepend(now);
}

function firstScreen() {
  const input = h("input", { maxLength: 30, autocomplete: "nickname", enterkeyhint: "go", "aria-label": tr("Your name"), dir: "auto" });
  const form = h("form.screen.first.on-orange", { onsubmit: (e) => {
    e.preventDefault();
    const name = clean(input.value);
    if (name.length < 3) return toast(why("badNick"));
    save("name", name);
    drawHome();
  } }, own(), h("h1", {}, tr("What's your name?")), input, h("button.pill", {}, tr("Continue")));
  form.lastChild.type = "submit";
  return form;
}

const clean = (name) => name.trim().replace(/\s+/g, " ").slice(0, 30);

function homeScreen(name) {
  const cards = servers.map((s) => h(".server", {},
    h("button.go", { onclick: () => connect(s) }, serverFace(s.name), h("span.grow", {}, h("strong.cut", { dir: "auto" }, s.name), h("small.cut", {}, s.kind === "duskhope" ? "DuskHope" : s.kind === "teamspeak" ? "TeamSpeak" : s.address ?? "voiceteam.ir"))),
    h("button.round", { "aria-label": tr("Edit"), onclick: () => edit(s) }, icon("dots_three_vertical"))));
  return h("main.screen.home", {},
    h("header.hero.on-orange", {}, h(".bar", {}, logo(), h("button.round", { "aria-label": tr("Settings"), onclick: openSettings }, icon("sliders_horizontal"))),
      h("h1", {}, tr("Hi"), h("br"), h("span", { dir: "auto" }, name)), h("button.rename", { onclick: rename }, tr("Change name")), own()),
    h(".surface", {}, h(".scroll", {}, h(".servers", {}, installHint(), cards, !cards.length && h(".empty", {}, h("b", {}, tr("Join a TeamSpeak or DuskHope server.")), tr("Servers you connect to will show up here.")))),
      h(".foot", {}, h("button.pill.main", { onclick: () => add() }, icon("plus"), tr("Add a server")))));
}

/** Safari on an iPhone does not offer it by itself. */
function installHint() {
  if (navigator.standalone !== false || load("hinted")) return null;
  const el = h(".hint", {}, h(".grow", {}, h("b", {}, icon("export"), tr("Add DuskHope to your Home Screen")), tr("Tap Share, then “Add to Home Screen”. Do it before you add servers: the app on your Home Screen keeps its own list.")),
    h("button.round", { "aria-label": tr("Close"), onclick: () => { save("hinted", true); el.remove(); } }, icon("x")));
  return el;
}

function rename() {
  const name = field(tr("Your name"), { value: load("name"), maxLength: 30, autocomplete: "nickname", dir: "auto" });
  ask(tr("Change name"), tr("Save"), [name], () => {
    const wanted = clean(name.input.value);
    if (wanted.length < 3) return why("badNick");
    save("name", wanted);
    drawHome();
  });
}

/** A sheet with fields. `done` returns what is wrong, or nothing. */
function ask(title, button, content, done) {
  const wrong = h("p.wrong", { role: "alert" });
  const send = h("button.pill.main", {}, button);
  send.type = "submit";
  const form = h("form", { onsubmit: async (e) => {
    e.preventDefault();
    send.disabled = true;
    const problem = await done();
    send.disabled = false;
    if (problem) wrong.textContent = problem;
    else box.close();
  } }, content, wrong, send);
  const box = sheet(title, form);
  form.querySelector("input")?.focus();
  return box;
}

function add(prefilled = "", problem) {
  const where = field(tr("Address or invite link"), { value: prefilled, inputMode: "url", enterkeyhint: "go" }, tr("Paste an invite link from the server's owner, or type the address of a VoiceTeam server: its name, or its IP with the port."));
  const password = field(tr("Password (optional)"), { type: "password", autocomplete: "current-password", enterkeyhint: "go" });
  const box = ask(tr("Add a server"), tr("Join"), [where, password], () => {
    const found = parse(where.input.value);
    if (!found) return where.input.value.includes("://") ? tr("This invite link can't be used here.") : tr("No server found at this address. Check it for typos.");
    const same = servers.find((s) => (found.server ? s.server === found.server : s.address === found.address));
    const entry = same ? Object.assign(same, found.key || found.address ? found : {}) : { id: crypto.randomUUID(), name: found.address ?? "VoiceTeam", isNew: true, ...found };
    if (password.input.value) passwords.set(entry.id, { ...passwords.get(entry.id), password: password.input.value });
    connect(entry);
  });
  box.querySelector("form").after(row("user", tr("My servers"), () => mine(connectMine), { note: "voiceteam.ir" }));
  if (problem) box.querySelector(".wrong").textContent = problem;
}

/** One of the user's own, as the site told us. */
function connectMine(found) {
  document.querySelectorAll("dialog").forEach((d) => d.close());
  const same = servers.find((s) => s.server === found.server);
  connect(same ? Object.assign(same, { own: true }) : { id: crypto.randomUUID(), isNew: true, ...found });
}

/** An address only fails when no server at VoiceTeam has it. A server without one needs a link that works, or its owner. */
function refused(entry) {
  if (entry.address) return add(entry.address, tr("No VoiceTeam server has this address. Check it for typos."));
  const box = sheet(tr("You can't join this server"),
    h("p", {}, why("notFound")),
    row("user", token() ? tr("My servers") : tr("It is my server: sign in"), () => { box.close(); mine(connectMine); }),
    row("plus", tr("Add a server"), () => { box.close(); add(); }));
}

function edit(entry) {
  const name = field(tr("Server name"), { value: entry.name, maxLength: 60, dir: "auto" });
  const nick = field(tr("Your name"), { value: entry.nick ?? "", placeholder: load("name"), maxLength: 30, dir: "auto" });
  const box = ask(entry.name, tr("Save"), [name, nick], () => {
    const wanted = clean(nick.input.value);
    if (wanted && wanted.length < 3) return why("badNick");
    const called = name.input.value.trim();
    keepServers(servers.map((s) => (s.id === entry.id ? { ...s, name: called || s.name, named: s.named || (!!called && called !== s.name), nick: wanted || undefined } : s)));
  });
  box.querySelector(".body").append(
    invite(entry) && row("user_plus", tr("Share the invite link"), () => share(entry)) || "",
    row("x", tr("Remove"), () => {
      if (!confirm(tr("Remove this server from the list?"))) return;
      box.close();
      keepServers(servers.filter((s) => s.id !== entry.id));
    }, { danger: true }));
}

/** Without a key it opens nothing, unless the server is open to all. */
const invite = (s) => s.server && (s.key || !s.own) && `https://voiceteam.ir/join/${s.server}${s.key ? "?k=" + s.key : ""}`;

async function share(entry) {
  const url = invite(entry);
  try {
    if (navigator.share) return await navigator.share({ url, title: entry.name });
    await navigator.clipboard.writeText(url);
    toast(tr("Invite link copied"));
  } catch {
    // They changed their mind.
  }
}

// ───────────────────────── a call ─────────────────────────

/** Has to run right in the tap, or iPhone gives no sound. */
function connect(entry, given = passwords.get(entry.id) ?? {}) {
  const missing = unsupported();
  if (missing) return toast(why(missing));
  if (call) return;
  const nick = entry.nick || load("name");
  const get = async () => {
    const answer = await ticket(entry, nick);
    if (answer.token) learn(entry, answer);
    return answer;
  };
  call = new Call(entry, {
    ticket: get, login: given, settings, tone, openSettings,
    share: invite(entry) && (() => share(entry)),
    secret: (account) => passwords.set(entry.id, Object.assign(given, { account })),
    over: (code) => ended(entry, given, code),
  });
  home?.remove();
  document.body.prepend(call.el);
  call.started.catch((e) => {
    console.error(e);
    call?.engine.giveUp(["NotAllowedError", "NotFoundError"].includes(e.name) ? "mic" : "network");
  });
}

/** From the site: what the server is called, and by which of the two programs it runs. */
function learn(entry, { name, kind }) {
  if (name && !entry.named) entry.name = String(name).slice(0, 60);
  entry.kind = kind;
  const { isNew, ...kept } = entry;
  servers = servers.some((s) => s.id === entry.id) ? servers.map((s) => (s.id === entry.id ? kept : s)) : [...servers, kept];
  save("servers", servers);
}

function ended(entry, given, code) {
  const old = call;
  call = null;
  document.querySelectorAll("dialog").forEach((d) => d.close());
  if (old.chat) history.back();
  old.remove();
  drawHome();
  if (code === "bad_password" || code === "name_taken" || code === "bad_account") return askAgain(entry, given, code);
  if (code === "notFound") return refused(entry);
  if (code) toast(why(code));
}

function askAgain(entry, given, code) {
  const account = code !== "bad_password";
  const nick = account && field(tr("Your name"), { value: entry.nick ?? load("name"), maxLength: 30, autocomplete: "username", dir: "auto" });
  const password = field(account ? tr("Account password") : tr("Server password"), { type: "password", autocomplete: "current-password" }, tr("Your passwords are not saved. Your iPhone can offer to keep them."));
  const tried = account ? given.account : given.password;
  const box = ask(entry.name, tr("Join"), [h("p", { className: tried ? "wrong" : "" }, tried || account ? why(code) : tr("This server needs a password.")), nick, password], () => {
    if (nick) {
      const wanted = clean(nick.input.value);
      if (wanted.length < 3) return why("badNick");
      if (wanted !== load("name")) entry.nick = wanted;
    }
    const now = { ...given, [account ? "account" : "password"]: password.input.value };
    passwords.set(entry.id, now);
    connect(entry, now);
  });
  if (nick) box.querySelector("input[type=password]").focus();
}

// ───────────────────────── settings ─────────────────────────

function openSettings() {
  const redraw = async (change) => {
    set(change);
    await setLanguage();
    box.close();
    drawHome();
    if (!call) openSettings();
  };
  const level = h("i");
  const more = h("div", { hidden: settings.mode !== "vad" },
    h("label.field", {}, h("span", {}, tr("Sensitivity")), h("input", { type: "range", min: 0.004, max: 0.08, step: 0.002, value: settings.threshold, oninput: (e) => set({ threshold: Number(e.target.value) }) }),
      h("small", {}, tr("Lower: quiet voices are sent too. Higher: less noise."))),
    call && h(".meter", {}, level));
  const box = sheet(tr("Settings"),
    choice(tr("Send my voice"), [["vad", tr("Automatic")], ["ptt", tr("Push to talk")], ["open", tr("Always on")]], settings.mode, (mode) => { set({ mode }); more.hidden = mode !== "vad"; }),
    more,
    toggle(tr("Sounds for messages, and for people who come and go"), settings.sounds, (sounds) => set({ sounds })),
    choice(tr("Look"), [["dark", tr("Dark")], ["light", tr("Light")], ["system", tr("Like the system")]], settings.look, (look) => set({ look })),
    // In a call it would have to be drawn anew.
    !call && choice(tr("Language"), [["system", tr("Like the system")], ["en", "English"], ["fa", "فارسی"]], settings.lang, (wanted) => redraw({ lang: wanted })),
    signedIn(() => { box.close(); toast(tr("You are signed out")); }),
    h("p", {}, tr("Keep DuskHope open while you talk: iPhone stops the microphone of web apps in the background.")),
    h("p", {}, "DuskHope " + VERSION));
  if (!call) return;
  const tick = () => {
    if (!box.open || !call) return;
    level.style.transform = `scaleX(${Math.min(1, call.engine.level / 0.08)})`;
    requestAnimationFrame(tick);
  };
  tick();
}

// ───────────────────────── the page ─────────────────────────

/**
 * iPhone lays its keyboard over the page, and moves the page. On the Home Screen `innerHeight` may shrink along with it, so
 * the keyboard is what is missing from the tallest we have seen at this width.
 */
const tallest = new Map();
const typing = () => document.activeElement?.matches("textarea, input:not([type=range], [type=checkbox], [type=radio])");
let keyboardOpen = false;

function fit() {
  const v = visualViewport, root = document.documentElement;
  const full = Math.max(tallest.get(innerWidth) ?? 0, innerHeight, root.clientHeight, v.height);
  tallest.set(innerWidth, full);
  const keyboard = full - v.height > 120 && (typing() || keyboardOpen);
  // The page may also stay where the keyboard pushed it.
  scrollTo(0, 0);
  root.classList.toggle("keyboard", keyboard);
  root.style.setProperty("--height", keyboard ? v.height + "px" : "var(--full)");
  // How far the part that can be seen was moved, if the page did not stay where it belongs.
  root.style.setProperty("--shift", keyboard ? v.offsetTop + "px" : "0px");
  if (keyboard && !keyboardOpen) document.activeElement.scrollIntoView({ block: "nearest" });
  keyboardOpen = keyboard;
}
visualViewport.addEventListener("resize", fit);
visualViewport.addEventListener("scroll", fit);
// Not every version says so when the keyboard has come or gone.
for (const what of ["focusin", "focusout"]) addEventListener(what, () => [50, 400, 800].forEach((ms) => setTimeout(fit, ms)));
fit();

addEventListener("popstate", () => call?.closeChat());
addEventListener("pagehide", (e) => e.persisted || call?.engine.leave());

function opened() {
  // `#join=…` with an invite link or an address, for a page that leads here. Nothing happens without a tap.
  const link = new URLSearchParams(location.hash.slice(1)).get("join");
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
  if (link && !call && load("name")) add(link.slice(0, 500));
}
addEventListener("hashchange", opened);

async function updates() {
  if (!("serviceWorker" in navigator)) return;
  const had = !!navigator.serviceWorker.controller;
  const reg = await navigator.serviceWorker.register(WORKER);
  const ready = (worker) => {
    // Not in the middle of a call.
    const use = () => (call ? toast(tr("Update ready. Tap to use it."), use) : worker.postMessage("now"));
    toast(tr("Update ready. Tap to use it."), use);
  };
  if (reg.waiting && had) ready(reg.waiting);
  reg.addEventListener("updatefound", () => {
    const worker = reg.installing;
    worker.addEventListener("statechange", () => worker.state === "installed" && had && ready(worker));
  });
  navigator.serviceWorker.addEventListener("controllerchange", () => had && !call && location.reload());
}

set({});
await setLanguage();
drawHome();
opened();
updates().catch((e) => console.warn("no offline copy", e));
if (tone) window.duskhope = { get call() { return call; }, lang };
