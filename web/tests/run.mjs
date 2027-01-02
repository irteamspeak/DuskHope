// The parts of the web app that need no browser: `node web/tests/run.mjs`. In a browser, import it from a page.
globalThis.location ??= { hostname: "voiceteam.ir" };
const { parse } = await import("../js/api.js");
const { arrange, heading, places, visible } = await import("../js/channels.js");
const { chosen, features } = await import("../js/face.js");
const { Talks } = await import("../js/chat.js");
const { Jitter, LEAST, MOST } = await import("../worklets/jitter.js");

let failed = 0, passed = 0;
function same(what, got, wanted) {
  if (JSON.stringify(got) === JSON.stringify(wanted)) return passed++;
  failed++;
  console.error(`${what}\n  got    ${JSON.stringify(got)}\n  wanted ${JSON.stringify(wanted)}`);
}

// ── what people paste
const key = "abc.DEF_123-x";
same("a link", parse(`https://voiceteam.ir/join/srv1?k=${key}`), { server: "srv1", key });
same("a whole invitation", parse(`بیا اینجا:\nhttps://voiceteam.ir/join/srv1?k=${key}\nمی‌بینمت`), { server: "srv1", key });
same("a public one", parse("https://www.voiceteam.ir/join/srv1/"), { server: "srv1" });
same("somebody else's site", parse("https://evil.example/join/srv1?k=1"), null);
same("a name that looks like ours", parse("https://voiceteam.ir.evil.example/join/srv1"), null);
same("an address", parse(" TS.Example.com:9987 "), { address: "ts.example.com:9987" });
same("an IP address", parse("78.108.123.145:9004"), { address: "78.108.123.145:9004" });
same("in Persian digits", parse("۷۸.۱۰۸.۱۲۳.۱۴۵:۹۰۰۴"), { address: "78.108.123.145:9004" });
same("TeamSpeak's link", parse("ts3server://ts.example.com?port=9988&cid=5"), { address: "ts.example.com:9988" });
same("ours", parse("duskhope://join?address=example.com%3A7878&channel=5"), { address: "example.com:7878" });
same("nothing", parse("hello there"), null);
same("empty", parse(""), null);

// ── channels
const ch = (id, order, parent = 0, name = "c" + id) => ({ id, order, parent, name });
const ids = (list) => list.map((c) => c.id);
const tree = [ch(3, 2), ch(1, 0), ch(5, 4, 1), ch(2, 1), ch(4, 0, 1)];
const people = [{ id: 1, channel: 5, name: "a" }];
same("in the order of the chain", ids(arrange(tree, people)), [1, 4, 5, 2, 3]);
same("the one above is not there yet", ids(arrange([ch(3, 9), ch(1, 0)], [])), [1, 3]);
same("a ring has an end", ids(arrange([ch(1, 0), ch(2, 3, 2), ch(3, 2, 2)], [])), [1]);
same("DuskHope's, all after the same one", ids(arrange([ch(1, 0), ch(2, 0), ch(3, 0)], [])), [1, 2, 3]);
const all = arrange(tree, people);
same("folded", ids(visible(all, { folded: [1], hideEmpty: false })), [1, 2, 3]);
same("without the empty ones", ids(visible(all, { folded: [], hideEmpty: true })), [1, 5]);
same("ours is above", ids(visible(all, { folded: [], hideEmpty: false, here: 5 })), [1, 4, 2, 3]);
same("a new channel can go anywhere", ids(places(all, undefined, 4)), [1, 4, 5, 2, 3]);
same("not into itself or what is inside it", ids(places(all, 1, 4)), [2, 3]);
same("not too deep", ids(places(all, undefined, 1)), [1, 2, 3]);
same("nor what is inside it", ids(places(all, 1, 1)), []);
const look = (name, depth = 0) => heading({ name, depth });
same("a heading", look("[cspacer1]Gaming"), { text: "Gaming", align: "c" });
same("a line", look("[*spacer2]_"), "");
same("a line of dots", look("[spacer3]..."), "");
same("only at the top", look("[cspacer1]Gaming", 1), null);
same("a channel in brackets", look("[EU] Gaming"), null);

// ── faces: the values are those in the tests of avatar.rs
for (const [name, code] of [["Amir", "3530000403"], ["Sara", "0240000204"], ["آرش", "0620001700"], ["", "1500000502"], ["کاربر 12", "1640120753"], ["a very long name 🎉", "3410010303"], ["Leila", "1a50200715"]]) {
  same("the face of " + name, chosen(name).map((n) => n.toString(36)).join(""), code);
}
same("features stay in the face", ["a", "Sara", "آرش"].every((n) => { const f = features(n); return f.apart >= 8 && f.apart <= 11 && f.eyes >= 22 && f.eyes <= 25 && f.mouth >= 5 && f.mouth <= 8; }), true);

// ── private talks
const talks = new Talks();
talks.with({ id: 7, name: "Sara" });
talks.follow([{ id: 7, name: "Sara!" }], false);
same("somebody who took another name", talks.private[0].name, "Sara!");
talks.follow([{ id: 9, name: "Sara!" }], false);
same("nobody inherits a talk by taking the name", talks.private[0].id, null);
talks.follow([{ id: 12, name: "Sara!" }], true);
same("we came back, all have new ids", talks.private[0].id, 12);

// ── the jitter buffer
const FRAME = 960, frame = () => new Float32Array(FRAME).fill(0.5);
function play(j, samples) {
  let heard = 0;
  // A frame is not a whole number of the audio thread's steps.
  for (j.due = (j.due ?? 0) + samples; j.due >= 128; j.due -= 128) {
    const out = new Float32Array(128);
    j.mix(out, 1);
    heard += out.reduce((n, v) => n + (v !== 0), 0);
  }
  return heard;
}
let j = new Jitter();
j.push(frame());
same("waits for more", play(j, FRAME), 0);
j.end();
same("a short word is played as well", play(j, 2 * FRAME) > FRAME - 2, true);
j = new Jitter();
for (let i = 0; i < 100; i++) { j.push(frame()); play(j, FRAME); }
same("a good line: little is kept back", [j.want, j.queued <= LEAST], [LEAST, true]);
for (let n = 0; n < 12; n++) {
  play(j, 10 * FRAME); // nothing for 200 ms, then all of it at once
  for (let i = 0; i < 10; i++) j.push(frame());
  for (let i = 0; i < 20; i++) { j.push(frame()); play(j, FRAME); }
}
same("a bad line: more is kept back, up to a limit", [j.want > LEAST, j.want <= MOST], [true, true]);
const bad = j.want;
for (let i = 0; i < 3000; i++) { j.push(frame()); play(j, FRAME); }
same("a minute of calm: less again", j.want < bad, true);
for (let i = 0; i < 200; i++) j.push(frame());
same("seconds at once are not played late", j.queued <= j.want * 2 + 80 * 48 + FRAME, true);

console.log(`${passed} passed, ${failed} failed`);
globalThis.result = { passed, failed };
if (failed) globalThis.process?.exit(1);
