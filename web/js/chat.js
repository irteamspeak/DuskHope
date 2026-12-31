// The chat of the channel and the private ones, over the call.
import { h, icon, keyed, text, toast } from "./dom.js";
import { person } from "./face.js";
import { lang, tr } from "./i18n.js";

const GROUP_MS = 5 * 60_000;
const MOST = 500;
const LONGEST = 1024;

/** What is written, of one server. `null` as a name is the channel. */
export class Talks {
  constructor() {
    this.channel = { name: null, lines: [], unread: 0, seen: 0 };
    this.private = [];
    this.count = 0;
  }

  all() {
    return [this.channel, ...this.private];
  }

  unread() {
    return this.all().reduce((n, t) => n + t.unread, 0);
  }

  add(talk, line) {
    line.key = ++this.count;
    const last = talk.lines.at(-1);
    line.lead = !line.system && (!last || last.system || last.from !== line.from || line.at - last.first > GROUP_MS);
    line.first = line.lead ? line.at : last?.first;
    talk.lines.push(line);
    if (talk.lines.length > MOST) talk.lines.shift();
  }

  /** The talk with somebody. Whoever writes again under another id is still the one with that name. */
  with({ id, name }) {
    let talk = this.private.find((t) => t.id === id && t.name === name) ?? this.private.find((t) => t.name === name);
    if (!talk) this.private.push((talk = { name, lines: [], unread: 0 }));
    talk.id = id;
    return talk;
  }

  /** `anew`: we have just come back, and everybody has another id. Otherwise nobody inherits a talk by taking a name. */
  follow(clients, anew) {
    const names = new Map(clients.map((c) => [c.id, c.name]));
    for (const t of this.private) {
      if (anew) t.id = clients.find((c) => c.name === t.name)?.id ?? null;
      else if (names.has(t.id)) t.name = names.get(t.id);
      else t.id = null;
    }
  }
}

function linked(said) {
  // TeamSpeak's own client puts marks around links.
  const plain = said.replace(/\[URL(?:=[^\]]*)?\](.*?)\[\/URL\]/gi, "$1");
  return plain.split(/(https?:\/\/[^\s<>"]+)/g).map((part, i) => (i % 2 ? h("a", { href: part, target: "_blank", rel: "noopener noreferrer" }, part) : part));
}

export class Chat {
  /** `call`: see call.js. */
  constructor(call) {
    this.call = call;
    this.talk = call.talks.channel;
    this.clock = new Intl.DateTimeFormat(lang, { hour: "2-digit", minute: "2-digit" });
    this.title = h("strong.cut");
    this.who = h("small.cut");
    this.mute = h("button.round.mute", { onclick: () => call.toggleMute() });
    this.tabs = h("nav.talks", { role: "tablist" });
    this.lines = h(".lines", { role: "log" });
    this.box = h(".scroll", {}, this.lines);
    this.input = h("textarea", { rows: 1, maxLength: LONGEST, enterkeyhint: "send", dir: "auto", autocapitalize: "sentences",
      onkeydown: (e) => {
        if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
        e.preventDefault();
        this.send();
      } });
    const send = h("button.round.send", { "aria-label": tr("Send"), onclick: () => this.send() }, icon("arrow_up"));
    // Or the keyboard would go away after every message.
    send.addEventListener("pointerdown", (e) => e.preventDefault());
    this.el = h("section.screen.chat.slide", {},
      h("header.above.on-orange", {}, h("button.round.turn", { "aria-label": tr("Back"), onclick: () => history.back() }, icon("arrow_left")), h(".grow", {}, this.title, this.who), this.mute),
      h(".surface", {}, this.tabs, this.box, h(".composer", {}, this.input, send)));
  }

  open(talk) {
    this.talk = talk;
    this.lines.replaceChildren();
    this.lines.kept = null;
    this.render(true);
  }

  render(jump = false) {
    const { call, talk } = this;
    const { talks } = call;
    talk.unread = 0;
    text(this.title, talk.name ?? call.channelName());
    text(this.who, call.whoTalks());
    call.paintMute(this.mute);
    this.tabs.hidden = !talks.private.length;
    keyed(this.tabs, talks.all(), (t) => t.name ?? "", (t) => h("button", { role: "tab", onclick: () => this.open(t) }, h("span.cut"), h("span.badge")), (el, t) => {
      el.setAttribute("aria-selected", t === talk);
      text(el.firstChild, t.name ?? call.channelName());
      el.lastChild.hidden = !t.unread;
      text(el.lastChild, String(t.unread));
    });
    this.input.placeholder = talk.name ? tr("Message {}", talk.name) : tr("Everyone sees these messages.");
    const low = jump || this.box.scrollHeight - this.box.scrollTop - this.box.clientHeight < 80;
    const had = this.lines.lastChild;
    if (talk.lines.length) {
      if (this.blank) this.lines.replaceChildren();
      this.blank = false;
      keyed(this.lines, talk.lines, (l) => l.key, (l) => this.line(l));
    } else {
      this.blank = true;
      this.lines.kept = null;
      this.lines.replaceChildren(h(".empty", {}, h("b", {}, talk.name ? tr("No messages yet") : tr("It's quiet in here")), !talk.name && tr("Say something, or send the first message.")));
    }
    if (low && had !== this.lines.lastChild) this.box.scrollTop = this.box.scrollHeight;
  }

  line(l) {
    if (l.system) return h(".line.system", {}, h("div", { dir: "auto" }, l.text));
    if (!l.lead) return h(".line", {}, h("div", { dir: "auto" }, linked(l.text)));
    return h(".line.lead", {}, person(l.from), h("header", {}, h("b.cut", {}, l.from), h("time", {}, this.clock.format(l.at))), h("div", { dir: "auto" }, linked(l.text)));
  }

  send() {
    const said = this.input.value.trim();
    if (!said) return;
    const { talk, call } = this;
    if (talk.name && talk.id === null) return toast(tr("They are no longer connected."));
    if (!call.engine.write(talk.name ? "private" : "channel", said, talk.name ? talk.id : undefined)) return toast(tr("Not connected right now. Try again in a moment."));
    this.input.value = "";
  }
}
