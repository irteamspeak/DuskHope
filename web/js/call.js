// The screen of a call.
import { arrange, heading, visible } from "./channels.js";
import { Chat, Talks } from "./chat.js";
import { field, h, icon, keyed, row, sheet, text, toast } from "./dom.js";
import { Engine } from "./engine.js";
import { person } from "./face.js";
import { tr } from "./i18n.js";
import { Manage, mark, roleName } from "./manage.js";
import { load, save } from "./store.js";
import { notice } from "./words.js";

export class Call {
  /** `over(code)`: it has ended. `about(server)`: what we learned of the server. `settings()`: opens them. */
  constructor(entry, { ticket, login, settings, over, secret, share, openSettings, tone }) {
    this.entry = entry;
    this.over = over;
    this.share = share;
    /** We have another password now, which we need to come back. */
    this.secret = secret;
    this.manage = new Manage(this);
    this.openSettings = openSettings;
    this.talks = new Talks();
    this.status = "connecting";
    this.voices = new Map();
    this.faces = new Map();
    this.view = load("view." + entry.id, { folded: [], hideEmpty: false });
    this.blocked = load("blocked", []);
    this.engine = new Engine({
      status: (s, code) => this.onStatus(s, code),
      state: (s) => this.onState(s),
      chat: (m) => this.onChat(m),
      notice: (code, message) => this.onNotice(code, message),
      manage: (m) => this.manage.told(m),
      voices: (v, sending) => this.onVoices(v, sending),
    }, ticket, login, settings);
    this.mode = settings.mode;
    this.build();
    this.onSeen = () => {
      if (document.hidden) return;
      this.stayAwake();
      this.draw();
    };
    document.addEventListener("visibilitychange", this.onSeen);
    this.stayAwake();
    this.started = this.engine.start({ tone });
  }

  build() {
    this.name = h("strong.cut", {}, this.entry.name);
    this.line = h("small.cut", { role: "status" });
    this.title = h("h1.cut");
    this.people = h(".faces");
    this.list = h("div");
    this.less = h("button.less", { onclick: () => this.keep({ hideEmpty: !this.view.hideEmpty }) });
    this.muteButton = h("button.pill.soft", { onclick: () => this.toggleMute() });
    this.deafButton = h("button.round", { "aria-label": tr("Stop hearing others"), onclick: () => this.toggleDeaf() });
    this.unread = h("span.badge", { hidden: true });
    this.holdBar = h("button.pill.hold", {}, icon("microphone"), tr("Hold to talk"));
    const hold = (on) => (e) => {
      e.preventDefault();
      if (on) this.holdBar.setPointerCapture(e.pointerId);
      this.holdBar.classList.toggle("held", on);
      this.engine.hold(on);
    };
    this.holdBar.addEventListener("pointerdown", hold(true));
    for (const end of ["pointerup", "pointercancel"]) this.holdBar.addEventListener(end, hold(false));
    this.holdBar.addEventListener("contextmenu", (e) => e.preventDefault());
    this.el = h("main.screen.call", {},
      h("header.above.on-orange", {},
        h(".bar", {}, h(".grow", {}, this.name, this.line),
          h("button.leave", { onclick: () => this.engine.leave() }, tr("Leave")),
          h("button.round", { "aria-label": tr("More"), onclick: () => this.more() }, icon("dots_three"))),
        this.title, this.people),
      h(".surface", {},
        h(".scroll", {}, h(".channels", {}, this.list, this.less)),
        this.holdBar,
        h("footer.controls", {}, this.muteButton, this.deafButton,
          h("button.round", { "aria-label": tr("Chat"), onclick: () => this.openChat() }, icon("chat_circle"), this.unread))));
    this.draw();
  }

  use(settings) {
    this.mode = settings.mode;
    this.engine.use(settings);
    this.draw();
  }

  async stayAwake() {
    try {
      if (!this.ended && (!this.awake || this.awake.released)) this.awake = await navigator.wakeLock?.request("screen");
      if (this.ended) this.awake?.release();
    } catch {
      // In low power mode there is none.
    }
  }

  keep(change) {
    Object.assign(this.view, change);
    save("view." + this.entry.id, this.view);
    this.draw();
  }

  // ───────────────────────── what happens ─────────────────────────

  onStatus(status, code) {
    if (status === "ended") {
      this.ended = true;
      document.removeEventListener("visibilitychange", this.onSeen);
      this.awake?.release().catch(() => {});
      this.awake = null;
      return this.over(code);
    }
    if (status === "connected") this.anew = true;
    this.status = status;
    this.draw();
  }

  onState(state) {
    this.state = state;
    if (state.clients.some((c) => c.id === state.own)) {
      this.talks.follow(state.clients, this.anew);
      this.anew = false;
      for (const c of state.clients) if (this.blocked.includes(c.name)) this.engine.out.port.postMessage({ id: c.id, gain: 0 });
    }
    this.draw();
  }

  onChat(m) {
    if (!m.mine && this.blocked.includes(m.from)) return;
    const { talks } = this;
    if (m.target === "poke") {
      if (m.mine) return;
      const said = m.text ? tr("{} poked you: {}", m.from, m.text) : tr("{} poked you", m.from);
      talks.add(talks.channel, { system: true, text: said, at: m.at });
      this.engine.play("poke");
      toast(said);
    } else {
      const talk = m.target === "private" && m.with ? talks.with(m.with) : talks.channel;
      talks.add(talk, { from: m.from, text: m.text, at: m.at });
      if (!m.mine && !(this.chat?.talk === talk && !document.hidden)) {
        talk.unread++;
        this.engine.play("message");
      }
    }
    this.draw();
  }

  onNotice(code, message) {
    if (code === "channel_password" && this.wanted) return this.askPassword(this.wanted, true);
    toast(notice(code, message));
  }

  onVoices(voices, sending) {
    this.voices = voices;
    this.sending = sending;
    if (!document.hidden) this.paintVoices();
  }

  // ───────────────────────── drawing ─────────────────────────

  /** What the server tells may come ten times a second: at most one drawing per frame, and none that nobody sees. */
  draw() {
    if (this.drawing || document.hidden) return;
    this.drawing = requestAnimationFrame(() => {
      this.drawing = 0;
      if (!this.ended) this.render();
    });
  }

  own() {
    return this.state?.clients.find((c) => c.id === this.state.own);
  }

  channelName() {
    const here = this.own()?.channel;
    return this.state?.channels.find((c) => c.id === here)?.name ?? this.entry.name;
  }

  voiceOf(p) {
    const own = p.id === this.state?.own;
    if (own ? this.sending : this.voices.has(p.id)) return "talk";
    return p.input_muted || p.output_muted || p.away ? "off" : "quiet";
  }

  whoTalks() {
    const names = (this.state?.clients ?? []).filter((c) => this.voiceOf(c) === "talk" && c.channel === this.own()?.channel).map((c) => c.name);
    if (!names.length) return tr("Nobody is talking");
    return names.length === 1 ? tr("{} is talking", names[0]) : tr("{} are talking", names.join(", "));
  }

  paintVoices() {
    for (const [p, el] of this.faces.values()) {
      const voice = this.voiceOf(p);
      if (el.dataset.voice !== voice) el.dataset.voice = voice;
    }
    if (this.chat) text(this.chat.who, this.whoTalks());
  }

  paintMute(button) {
    const { muted } = this.engine;
    if (button.painted === muted) return;
    button.painted = muted;
    button.setAttribute("aria-pressed", muted);
    const said = muted ? tr("Unmute") : tr("Mute");
    button.replaceChildren(icon(muted ? "microphone_slash" : "microphone"), ...(button.classList.contains("round") ? [] : [said]));
    button.setAttribute("aria-label", said);
  }

  statusLine() {
    switch (this.status) {
      case "connected": return this.own() ? tr("{} online", this.state.clients.length) : tr("Connecting…");
      case "queued": return tr("Many people are joining. Your turn comes in a moment…");
      case "identity": return tr("Getting ready for this server. This can take a minute…");
      case "reconnecting": return tr("connection lost, reconnecting…");
      default: return tr("Connecting…");
    }
  }

  render() {
    const own = this.own();
    if (this.state?.server.name && !this.entry.named) text(this.name, this.state.server.name);
    text(this.line, this.statusLine());
    this.paintMute(this.muteButton);
    if (this.deafButton.painted !== this.engine.deaf) {
      const deaf = (this.deafButton.painted = this.engine.deaf);
      this.deafButton.setAttribute("aria-pressed", deaf);
      this.deafButton.replaceChildren(icon(deaf ? "ear_slash" : "headphones"));
    }
    this.holdBar.hidden = this.mode !== "ptt";
    const unread = this.talks.unread();
    this.unread.hidden = !unread;
    text(this.unread, String(unread));
    text(this.title, own ? this.channelName() : "…");
    if (own) {
      const { channels, clients } = this.state;
      // Ourselves first, then by name.
      const here = clients.filter((c) => c.channel === own.channel).sort((a, b) => (b.id === own.id) - (a.id === own.id) || a.name.localeCompare(b.name));
      this.faces.clear();
      keyed(this.people, here, (p) => p.id + p.name, (p) => h("button.who", { onclick: () => this.person(p.id) }, person(p.name), h("span.cut", {}, p.name), h("i.sign", { hidden: true })), (el, p) => {
        this.faces.set(p.id, [p, el]);
        this.sign(el.lastChild, p);
      });
      this.arranged = arrange(channels, clients);
      const shown = visible(this.arranged, { ...this.view, here: own.channel });
      keyed(this.list, shown, (c) => `${c.id} ${c.children} ${c.name}`, (c) => this.channel(c), (el, c) => this.updateChannel(el, c, own));
      this.less.hidden = !this.view.hideEmpty && !this.arranged.some((c) => !c.total);
      text(this.less, this.view.hideEmpty ? tr("Show empty channels") : tr("Hide empty channels"));
      this.paintVoices();
    }
    this.chat?.render();
  }

  sign(el, p) {
    const loud = this.engine.volumeOf(p.name);
    const symbol = this.blocked.includes(p.name) ? "prohibit" : loud === 0 ? "speaker_slash" : p.output_muted ? "ear_slash" : p.away ? "moon" : mark(p) ? mark(p) : loud < 1 ? "speaker_low" : loud > 1 ? "speaker_high" : null;
    if (el.symbol === symbol) return;
    el.symbol = symbol;
    el.hidden = !symbol;
    el.replaceChildren(...(symbol ? [icon(symbol)] : []));
  }

  channel(c) {
    const look = heading(c);
    if (look === "") return h(".heading.divider");
    if (look) return h(".heading." + look.align, {}, look.text);
    const fold = c.children && h("button.fold", { onclick: () => {
      const { folded } = this.view;
      this.keep({ folded: folded.includes(c.id) ? folded.filter((id) => id !== c.id) : [...folded, c.id] });
    } }, icon("caret_down"));
    const el = h(".channel", {},
      h("button.go", { onclick: () => this.go(c.id) }, h("b.cut", {}, c.name), h("span"), h("span.names.cut")),
      fold,
      h("button.people", { "aria-label": tr("People online"), onclick: () => this.crowd(c.id) }, icon("dots_three_vertical")));
    el.fold = fold;
    return el;
  }

  updateChannel(el, c, own) {
    if (!el.classList.contains("channel")) return;
    el.style.setProperty("--depth", c.depth);
    el.classList.toggle("mine", c.id === own.channel);
    const [, lock, names] = el.children[0].children;
    if (lock.on !== c.password) {
      lock.on = c.password;
      lock.replaceChildren(...(c.password ? [icon("lock_simple")] : []));
    }
    const shut = this.view.folded.includes(c.id);
    text(names, shut && c.total ? String(c.total) : c.people.map((p) => p.name).join(", "));
    el.fold && el.fold.setAttribute("aria-expanded", !shut);
    el.fold && el.fold.setAttribute("aria-label", shut ? tr("Show the channels inside {}", c.name) : tr("Hide the channels inside {}", c.name));
    el.lastChild.hidden = !c.people.length && !this.manage.admin;
  }

  // ───────────────────────── what one can do ─────────────────────────

  toggleMute() {
    const { muted } = this.engine;
    this.engine.setMuted(!muted, false);
    this.draw();
  }

  toggleDeaf() {
    const deaf = !this.engine.deaf;
    if (deaf) this.before = this.engine.muted;
    // As it was before, not suddenly heard.
    this.engine.setMuted(deaf || !!this.before, deaf);
    this.draw();
  }

  go(id) {
    const c = this.state.channels.find((c) => c.id === id);
    if (!c || c.id === this.own()?.channel) return;
    this.wanted = c;
    if (c.password && !this.engine.roomPasswords.has(id)) return this.askPassword(c, false);
    this.engine.join(id, this.engine.roomPasswords.get(id));
  }

  askPassword(c, wrong) {
    this.engine.roomPasswords.delete(c.id);
    const password = field(tr("Channel password"), { type: "password", autocomplete: "off" });
    const form = h("form", { onsubmit: (e) => {
      e.preventDefault();
      box.close();
      this.engine.join(c.id, password.input.value);
    } }, h("p.wrong", {}, wrong ? tr("That was not the right password.") : ""), password, h("button.pill.main", { type: "submit" }, tr("Join")));
    form.lastChild.type = "submit";
    const box = sheet(tr("{} needs a password", c.name), form);
    password.input.focus();
  }

  crowd(id) {
    const c = this.arranged.find((c) => c.id === id);
    if (!c) return;
    const box = sheet(c.name, c.people.map((p) => this.personRow(p, () => { box.close(); this.person(p.id); }, p.role && p.role !== "Guest" ? roleName(p.role) : null)), this.manage.channel(c, () => box.close()));
  }

  personRow(p, onclick, note) {
    return h("button.row", { onclick, "data-voice": this.voiceOf(p) }, person(p.name), h("span.grow.cut", {}, p.name), note && h("small.cut", {}, note));
  }

  person(id) {
    const p = this.state.clients.find((c) => c.id === id);
    if (!p) return;
    if (p.id === this.state.own) {
      const { away } = this.engine;
      const box = sheet(p.name, row("moon", away ? tr("Online") : tr("Set as away"), () => { this.engine.setAway(!away); box.close(); }),
        p.role && row("user", tr("My account"), () => { box.close(); this.manage.account(); }, { note: roleName(p.role) }),
        row("sliders_horizontal", tr("Settings"), () => { box.close(); this.openSettings(); }));
      return;
    }
    const blocked = this.blocked.includes(p.name);
    const said = h("output", {}, Math.round(this.engine.volumeOf(p.name) * 100) + "%");
    const loud = h("input", { type: "range", min: 0, max: 200, step: 5, value: this.engine.volumeOf(p.name) * 100, oninput: () => {
      this.engine.setVolume(p.name, loud.value / 100);
      text(said, loud.value + "%");
      this.draw();
    } });
    const box = sheet(p.name,
      !blocked && h("label.field", {}, h("span", {}, tr("Volume"), " ", said), loud),
      !blocked && row("chat_circle", tr("Private message"), () => { box.close(); this.openChat(this.talks.with(p)); }),
      !blocked && row("hand_waving", tr("Poke"), () => { box.close(); this.poke(p); }),
      p.channel !== this.own()?.channel && row("arrow_up", tr("Join {}", this.state.channels.find((c) => c.id === p.channel)?.name ?? ""), () => { box.close(); this.go(p.channel); }),
      this.manage.person(p, () => box.close()),
      row("prohibit", blocked ? tr("Unblock") : tr("Block"), () => { box.close(); this.block(p, !blocked); }, { danger: !blocked }),
      !blocked && h("p", {}, tr("You don't hear them, and don't see what they write.")));
  }

  block(p, on) {
    this.blocked = on ? [...this.blocked, p.name] : this.blocked.filter((n) => n !== p.name);
    save("blocked", this.blocked);
    this.engine.out.port.postMessage({ id: p.id, gain: on ? 0 : this.engine.volumeOf(p.name) });
    this.draw();
  }

  poke(p) {
    const message = field(tr("Message (optional)"), { maxLength: 100, dir: "auto" });
    const form = h("form", { onsubmit: (e) => {
      e.preventDefault();
      box.close();
      // TeamSpeak's empty ones never arrive.
      if (!this.engine.write("poke", message.input.value.trim() || "👋", p.id)) toast(tr("Not connected right now. Try again in a moment."));
    } }, message, h("button.pill.main", {}, tr("Poke")));
    form.lastChild.type = "submit";
    const box = sheet(tr("Poke {}", p.name), form);
    message.input.focus();
  }

  more() {
    const box = sheet(this.state?.server.name || this.entry.name,
      this.state?.server.welcome && h("p", { dir: "auto" }, this.state.server.welcome.replace(/\[\/?\w+(=[^\]]*)?\]/g, "")),
      row("magnifying_glass", tr("Find a channel or person"), () => { box.close(); this.find(); }),
      this.share && row("user_plus", tr("Share the invite link"), () => { box.close(); this.share(); }),
      this.manage.server(() => box.close()),
      row("moon", this.engine.away ? tr("Online") : tr("Set as away"), () => { this.engine.setAway(!this.engine.away); box.close(); }),
      row("sliders_horizontal", tr("Settings"), () => { box.close(); this.openSettings(); }));
  }

  find() {
    const results = h("div");
    const wanted = field(tr("Find a channel or person"), { type: "search", enterkeyhint: "search", oninput: () => show() });
    const show = () => {
      const q = wanted.input.value.trim().toLowerCase();
      const match = (x) => x.name.toLowerCase().includes(q);
      const people = (this.state?.clients ?? []).filter(match), channels = (this.arranged ?? []).filter((c) => heading(c) === null && match(c));
      const name = (id) => this.state.channels.find((c) => c.id === id)?.name;
      results.replaceChildren(...(q ? [
        ...people.slice(0, 30).map((p) => this.personRow(p, () => { box.close(); this.person(p.id); }, name(p.channel))),
        ...channels.slice(0, 30).map((c) => row(c.password ? "lock_simple" : "caret_right", c.name, () => { box.close(); this.go(c.id); }, { note: c.people.length ? String(c.people.length) : null })),
      ] : []));
      if (q && !results.firstChild) results.append(h("p", {}, tr("No channel or person matches “{}”", q)));
    };
    const box = sheet(tr("Find a channel or person"), wanted, results);
    wanted.input.focus();
  }

  openChat(talk = this.talks.private.find((t) => t.unread && !this.talks.channel.unread) ?? this.talks.channel) {
    if (this.chat) return this.chat.open(talk);
    this.chat = new Chat(this);
    this.el.after(this.chat.el);
    // The channels under it are not reachable while the chat is open.
    this.el.inert = true;
    this.chat.open(talk);
    // So that swiping back closes it.
    history.pushState({ chat: true }, "");
  }

  closeChat() {
    if (!this.chat) return;
    this.chat.el.remove();
    this.chat = null;
    this.el.inert = false;
    this.draw();
  }

  remove() {
    this.closeChat();
    this.el.remove();
  }
}
