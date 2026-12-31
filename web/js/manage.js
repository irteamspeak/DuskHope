// Looking after a DuskHope server: people, channels, accounts and our own one. It follows the native app's manage.rs. What we
// may not do is left out, and the server checks everything again.
import { places } from "./channels.js";
import { choice, field, h, icon, row, sheet, text, toast, toggle } from "./dom.js";
import { person as face } from "./face.js";
import { tr } from "./i18n.js";
import { said } from "./words.js";

const RANKS = ["Guest", "Member", "Moderator", "Admin"];
const rank = (role) => RANKS.indexOf(role);
/** What the server takes, see the protocol crate. */
const NAME = 32, SERVER_NAME = 60, REASON = 80, SECRET = 8, DEPTH = 4;
const NAMES = 10, TREE = 4, SETUP = 11;

export function roleName(role) {
  return { Guest: tr("Guest"), Member: tr("Member"), Moderator: tr("Moderator"), Admin: tr("Admin") }[role];
}

export const mark = (p) => ({ Admin: "crown_simple", Moderator: "shield_check" })[p.role] ?? (p.dj ? "vinyl_record" : null);

export class Manage {
  constructor(call) {
    this.call = call;
    this.accounts = null;
    this.bans = [];
    this.djs = [];
  }

  /** Older bridges and TeamSpeak don't tell roles, so there is nothing to offer. */
  get role() { return this.call.own()?.role ?? null; }
  get admin() { return this.role === "Admin"; }
  get level() { return this.call.state?.server.level ?? 0; }

  send(ask) {
    const sent = this.call.engine.send({ t: "manage", ...ask });
    if (!sent) toast(tr("Not connected right now. Try again in a moment."));
    return sent;
  }

  told(m) {
    if (m.t === "people") {
      this.accounts = m.accounts;
      this.bans = m.bans;
      if (!this.admin) this.djs = [];
    } else if (m.t === "djs") this.djs = m.accounts;
    else if (m.t === "done") return this.done?.(m);
    this.redraw?.();
  }

  /** A sheet with a form: `send` returns what to ask of the server, or nothing if something is missing. */
  form(title, button, content, send, danger) {
    const form = h("form", { onsubmit: (e) => {
      e.preventDefault();
      const ask = send();
      if (ask && this.send(ask)) box.close();
    } }, content, h("button.pill" + (danger ? ".danger" : ".main"), {}, button));
    form.lastChild.type = "submit";
    const box = sheet(title, form);
    return box;
  }

  // ───────────────────────── one person ─────────────────────────

  /** What to add to the sheet about somebody else. */
  person(p, close) {
    if (!this.role) return [];
    const below = rank(this.role) >= rank("Moderator") && rank(this.role) > rank(p.role);
    const then = (what) => () => { close(); what(); };
    const roles = this.admin && p.role !== "Guest";
    return [
      below && row("arrows_left_right", tr("Move to a channel"), then(() => this.carry(p))),
      roles && this.roles(p.name, p.role),
      roles && this.dj(p.name, p.dj),
      this.admin && p.role === "Guest" && h("p", {}, tr("They need an account before they can have a role. They make one under “My account”.")),
      below && row("user_minus", tr("Kick"), then(() => this.kick(p)), { danger: true }),
      below && row("prohibit", tr("Ban"), then(() => this.ban(p)), { danger: true }),
    ];
  }

  roles(account, role) {
    return choice(tr("Role"), ["Member", "Moderator", "Admin"].map((r) => [r, roleName(r)]), role, (role) => this.send({ do: "role", account, role }));
  }

  dj(account, on) {
    return this.call.state.server.music && toggle(tr("DJ: controls the music bot"), on, (on) => this.send({ do: "dj", account, on }));
  }

  carry(p) {
    const box = sheet(tr("Move {} to", p.name), this.call.arranged.filter((c) => c.id !== p.channel).map((c) => {
      const el = row("caret_right", c.name, () => { box.close(); this.send({ do: "carry", to: p.id, channel: c.id }); });
      el.style.paddingInlineStart = 12 + c.depth * 18 + "px";
      return el;
    }));
  }

  kick(p) {
    const why = field(tr("Why (optional)"), { maxLength: REASON, dir: "auto" }, tr("They can come back."));
    this.form(tr("Kick {}", p.name), tr("Kick"), [why], () => ({ do: "kick", to: p.id, reason: why.input.value.trim() }), true);
  }

  ban(p) {
    let minutes = 60;
    const why = field(tr("Why (optional)"), { maxLength: REASON, dir: "auto" });
    this.form(tr("Ban {}", p.name), tr("Ban"), [
      choice(tr("How long"), [[60, tr("1 hour")], [1440, tr("1 day")], [null, tr("Forever")]], minutes, (m) => (minutes = m)), why,
      h("p.wrong", {}, tr("A ban also keeps out others on the same internet connection. Everybody who joins from a browser shares one, so for them kick is better.")),
    ], () => ({ do: "ban", to: p.id, reason: why.input.value.trim(), minutes }), true);
  }

  // ───────────────────────── channels ─────────────────────────

  /** What to add to the sheet about a channel. */
  channel(c, close) {
    if (!this.admin) return [];
    const start = this.start(c.id), then = (what) => () => { close(); what(); };
    return [
      row("pencil_simple", tr("Edit channel"), then(() => this.edit(c))),
      this.level >= TREE && c.depth < DEPTH && row("plus", tr("Add a channel inside"), then(() => this.edit(null, c.id))),
      !start && row("trash", tr("Delete channel"), then(() => this.drop(c)), { danger: true }),
    ];
  }

  /** Everyone starts in the first one, so it has to stay, and open. */
  start(id) {
    return this.call.arranged[0]?.id === id;
  }

  edit(c, inside = null) {
    const start = !!c && this.start(c.id);
    const name = field(tr("Channel name"), { value: c?.name ?? "", maxLength: NAME, dir: "auto" });
    let kind = c?.access && typeof c.access === "object" ? "Only" : c?.access ?? "Everyone";
    let quality = c?.quality ?? "Normal", idle = c?.idle ?? null;
    const picked = new Set(c?.access?.Only ?? []);
    const people = h("div"), about = h("p");
    const showPeople = () => {
      text(about, { Everyone: tr("Everyone on the server."), Members: tr("Everyone with an account."), Moderators: tr("Moderators and admins."), Only: tr("The people you pick here, and admins.") }[kind]);
      // Admins get in anyway.
      const some = (this.accounts ?? []).filter((a) => a.role !== "Admin");
      people.replaceChildren(...(kind !== "Only" ? [] : some.length ? some.map((a) => toggle(a.name, picked.has(a.name), (on) => (on ? picked.add(a.name) : picked.delete(a.name)))) : [h("p", {}, this.accounts ? tr("Nobody else has an account yet.") : tr("Loading…"))]));
    };
    const parent = h("select", {}, h("option", { value: "" }, tr("No other channel")), places(this.call.arranged, c?.id, DEPTH).map((x) => h("option", { value: x.id }, "  ".repeat(x.depth) + x.name)));
    parent.value = String(c ? c.parent || "" : inside ?? "");
    const minutes = h("div", { hidden: !idle }, choice(tr("After"), [5, 15, 30, 60].map((m) => [m, tr("{} min", m)]), idle ?? 15, (m) => (idle = m)));
    const box = this.form(c ? tr("Edit channel") : tr("Add a channel"), c ? tr("Save") : tr("Add"), [
      name,
      start ? h("p", {}, tr("Everyone starts here, so it stays open to all.")) : [
        choice(tr("Who may enter"), [["Everyone", tr("Everyone")], ["Members", tr("Members")], ["Moderators", tr("Staff")], ["Only", tr("Chosen")]], kind, (k) => { kind = k; showPeople(); }), about, people,
        this.level >= TREE && h("label.field", {}, h("span", {}, tr("Inside of")), parent)],
      this.level >= SETUP && [
        choice(tr("Sound quality"), [["Low", tr("Low")], ["Normal", tr("Normal")], ["High", tr("High")]], quality, (q) => (quality = q)),
        !start && toggle(tr("Move idle people to this channel"), !!idle, (on) => { idle = on ? 15 : null; minutes.hidden = !on; }), minutes],
    ].flat(), () => {
      const called = name.input.value.trim();
      if (!called) return void toast(said("a channel needs a name"));
      return { do: "channel", id: c?.id ?? null, name: called, access: kind === "Only" ? { Only: [...picked] } : kind, parent: Number(parent.value) || null, quality, idle };
    });
    showPeople();
    this.ask(box, showPeople);
    if (!c) name.input.focus();
  }

  drop(c) {
    this.form(tr("Delete {}?", c.name), tr("Delete channel"), [
      h("p", {}, tr("Its messages and files are deleted too. Whoever is in it goes back to the first channel.")),
      c.children && h("p.wrong", {}, tr("The channels inside it are deleted too.")),
    ], () => ({ do: "dropchannel", channel: c.id }), true);
  }

  // ───────────────────────── the server ─────────────────────────

  /** What to add to the sheet about the server. */
  server(close) {
    if (!this.role) return [];
    const then = (what) => () => { close(); what(); };
    return [
      row("user", tr("My account"), then(() => this.account()), { note: roleName(this.role) }),
      rank(this.role) >= rank("Moderator") && row("users_three", tr("Members and bans"), then(() => this.people())),
      this.admin && row("plus", tr("Add a channel"), then(() => this.edit(null))),
      this.admin && this.level >= NAMES && row("pencil_simple", tr("Rename the server"), then(() => this.rename())),
    ];
  }

  rename() {
    const name = field(tr("Server name"), { value: this.call.state.server.name, maxLength: SERVER_NAME, dir: "auto" }, tr("Everyone here sees this name, unless they gave the server one of their own."));
    this.form(tr("Rename the server"), tr("Save"), [name], () => name.input.value.trim() && { do: "rename", name: name.input.value.trim() });
  }

  /** Ask who has an account, and draw again whenever that changes while `box` is open. */
  ask(box, draw) {
    this.accounts = null;
    this.redraw = draw;
    box.addEventListener("close", () => { if (this.redraw === draw) this.redraw = null; });
    this.send({ do: "people" });
  }

  people() {
    const list = h("div");
    const draw = () => {
      if (!this.accounts) return list.replaceChildren(h("p", {}, tr("Loading…")));
      const me = this.call.own()?.name.toLowerCase();
      list.replaceChildren(
        ...this.accounts.map((a) => h(".account", {},
          h(".row.plain", {}, face(a.name), h("strong.grow.cut", { dir: "auto" }, a.name),
            a.name.toLowerCase() === me ? h("small", {}, roleName(a.role))
              : h("button.round", { "aria-label": tr("Delete the account"), onclick: () => this.dropAccount(a.name) }, icon("trash"))),
          a.name.toLowerCase() !== me && this.roles(a.name, a.role),
          this.dj(a.name, this.djs.includes(a.name)))),
        h("h3", {}, tr("Banned")),
        ...(this.bans.length ? this.bans.map((b) => this.banned(b)) : [h("p", {}, tr("Nobody is banned."))]));
    };
    const box = sheet(tr("Members and bans"), list);
    this.ask(box, draw);
    draw();
  }

  banned(b) {
    const until = b.until_ms && new Date(b.until_ms).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
    return h(".row.plain", {}, h("span.grow", {}, h("strong", { dir: "auto" }, b.name), h("br"), h("small", {}, (until ? tr("until {}, by {}", until, b.by) : tr("forever, by {}", b.by)) + (b.reason ? " · " + b.reason : ""))),
      h("button.pill.soft.small", { onclick: () => { this.send({ do: "unban", id: b.id }); this.send({ do: "people" }); } }, tr("Lift the ban")));
  }

  dropAccount(account) {
    if (confirm(tr("Really delete?") + " " + account)) this.send({ do: "dropaccount", account });
  }

  // ───────────────────────── our own account ─────────────────────────

  account() {
    const guest = this.role === "Guest", { call } = this;
    // The name is what the iPhone keeps the password under.
    const who = h("input", { value: call.own().name, autocomplete: "username", readOnly: true, hidden: true });
    const secret = field(guest ? tr("Choose a password") : tr("New password"), { type: "password", autocomplete: "new-password", maxLength: 128 }, tr("At least {} characters", SECRET));
    const key = field(tr("Admin key"), { type: "password", autocomplete: "off" }, guest ? tr("Is this your server? Paste its key, and you are its admin.") : null);
    const how = h("p", { role: "status" });
    const button = h("button.pill.main", {}, guest ? tr("Make an account") : tr("Save"));
    button.type = "submit";
    const over = (problem) => {
      how.className = problem ? "wrong" : "";
      button.disabled = false;
      text(how, problem ? said(problem) : "");
    };
    const form = h("form", { onsubmit: (e) => {
      e.preventDefault();
      const password = secret.input.value, code = this.admin ? "" : key.input.value.trim();
      if (!password && !code) return;
      if (password ? password.length < SECRET : this.role === "Guest") return over("the password is too short or too long");
      button.disabled = true;
      // A key only works for an account, so that comes first.
      this.done = ({ what, error }) => {
        if (error) return over(error);
        if (what === "secret") {
          call.secret(password);
          secret.input.value = "";
          if (code) return this.send({ do: "key", key: code });
        }
        this.done = null;
        box.close();
        toast(what === "key" ? tr("Key accepted.") : tr("Saved. You will need this password with your name."));
      };
      if (!this.send(password ? { do: "secret", secret: password } : { do: "key", key: code })) button.disabled = false;
    } }, who, secret, !this.admin && key, how, button);
    const box = sheet(tr("My account"), h("p", {}, guest ? tr("With an account, nobody else can use your name here.") : roleName(this.role)), form);
    box.addEventListener("close", () => (this.done = null));
  }
}
