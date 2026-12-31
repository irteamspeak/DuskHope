// The call: microphone → Opus → WebSocket → VoiceTeam's voice-bridge, and back. The bridge speaks to the TeamSpeak or
// DuskHope server; what goes over the WebSocket is in `docs/browser-voice.md` of its repository.

import { load, save } from "./store.js";

const RATE = 48_000;
const FRAME = 960; // 20 ms
/** Go on sending for this long after it got quiet, or the ends of words are cut off. */
const HANGOVER_MS = 400;
/** Frames from just before somebody began to talk, or the starts are. */
const BEFORE = 3;
/** The bridge says something every 5 seconds. */
const SILENCE_MS = 15_000;
/** Back from the background we want to know sooner. */
const RECHECK_MS = 5_500;
const PATIENCE_MS = 120_000;
/** Whoever was away for longer does not expect to be heard again. */
const AWAY_MS = 5 * 60_000;
/** More than about a second of voice that is not sent yet: the line is stuck, and nobody wants to hear it later. */
const STUCK = 8_000;
/** Close codes: broken, and the bridge restarts. Any other end was meant. */
const BROKEN = [1006, 1012];
/** What may be over at the next try. */
const PASSING = ["lost", "timeout", "ts_error", "already_connected", "server_full", "offline", "busy", "slow", "network", "unavailable"];
/** A token is good for a minute. */
const FRESH_MS = 45_000;
const RETURN_MS = 5_000;
const SETTLE_MS = 2_000;
/** Whoever sends nothing for this long is not talking. */
const TALK_MS = 300;

export function unsupported() {
  if (!isSecureContext) return "insecure";
  if (!("AudioEncoder" in window && "AudioDecoder" in window && "AudioWorkletNode" in window)) return "old";
  return null;
}

export class Engine {
  /**
   * `on`: status(name, code), state(state), chat(line), notice(code, message), manage(message), voices(set of ids, whether we send).
   * `ticket()`: a promise of `{ url, token }` or `{ error }`.
   */
  constructor(on, ticket, login, settings) {
    this.on = on;
    this.ticket = ticket;
    this.login = login;
    this.tab = crypto.randomUUID();
    this.ws = null;
    this.ctx = null;
    this.decoders = new Map();
    this.voices = new Map();
    this.sending = false;
    this.level = 0;
    this.held = false;
    this.before = [];
    this.loudAt = -Infinity;
    this.stamp = 0;
    this.muted = false;
    this.deaf = false;
    this.away = false;
    this.lostAt = null;
    this.room = null;
    this.roomPasswords = new Map();
    this.returnUntil = 0;
    this.names = new Map();
    this.volumes = load("volumes", {});
    this.company = new Set();
    this.cameAt = 0;
    this.stats = { sent: 0, heard: 0, decoded: 0 };
    this.use(settings);
    this.onShown = () => this.shown();
  }

  use({ mode, threshold, sounds }) {
    this.mode = mode;
    this.threshold = threshold;
    this.sounds = sounds;
  }

  /** To be called from a tap: only then may a page make sounds. */
  async start({ tone = false } = {}) {
    // Voice of a call, not music: it may be mixed with other apps, and the echo is taken out.
    if (navigator.audioSession) navigator.audioSession.type = "play-and-record";
    const ctx = (this.ctx = new AudioContext({ sampleRate: RATE, latencyHint: "interactive" }));
    this.on.status("connecting");
    // All at once: the question about the microphone may take the user a while.
    const at = (name) => new URL(`../worklets/${name}.js`, import.meta.url);
    const asked = Date.now();
    let [ticket] = await Promise.all([
      this.ask(),
      ctx.audioWorklet.addModule(at("capture")),
      ctx.audioWorklet.addModule(at("playback")),
      tone || this.openMic(),
    ]);
    // Somebody thought about the microphone for long.
    if (!this.over && !ticket.error && Date.now() - asked > FRESH_MS) ticket = await this.ask();
    if (this.over) return;
    if (ticket.error) return this.giveUp(ticket.error);
    this.out = new AudioWorkletNode(ctx, "playback", { numberOfInputs: 0, outputChannelCount: [1] });
    this.out.connect(ctx.destination);
    this.capture = new AudioWorkletNode(ctx, "capture", { numberOfInputs: 1, numberOfOutputs: 0 });
    this.capture.port.onmessage = ({ data }) => this.frame(data.samples, data.rms);
    if (tone) this.playInstead();
    else this.plug();
    this.setupEncoder();
    this.watch = setInterval(() => this.check(SILENCE_MS), 5_000);
    document.addEventListener("visibilitychange", this.onShown);
    // A call or an alarm takes the sound away, and does not always give it back.
    ctx.onstatechange = () => ctx.state !== "running" && !document.hidden && ctx.resume().catch(() => {});
    this.open(ticket);
  }

  ask() {
    return this.ticket().catch(() => ({ error: "network" }));
  }

  // ───────────────────────── the connection ─────────────────────────

  open({ url, token }) {
    this.failed = "";
    this.beats = false;
    const ws = (this.ws = new WebSocket(url));
    ws.binaryType = "arraybuffer";
    ws.onopen = () => {
      const { password, account } = this.login;
      ws.send(JSON.stringify({ t: "hello", token, tab: this.tab, password: password || undefined, account: account || undefined, identity: load("identity") ?? undefined }));
    };
    ws.onmessage = ({ data }) => {
      if (this.ws !== ws) return;
      this.heardAt = Date.now();
      if (typeof data === "string") this.told(JSON.parse(data));
      else this.heard(new Uint8Array(data));
    };
    ws.onclose = ({ code }) => this.ws === ws && this.ended(BROKEN.includes(code));
  }

  ended(broken) {
    this.ws = null;
    this.up = false;
    this.quiet();
    const back = this.lostAt !== null ? broken || PASSING.includes(this.failed) : this.joined && (broken || this.failed === "lost");
    if (back) this.comeBack();
    else this.giveUp(this.failed || (broken ? "network" : ""));
  }

  comeBack() {
    const now = Date.now();
    this.lostAt ??= now;
    const since = now - this.lostAt;
    if (since > PATIENCE_MS) return this.giveUp("lost");
    this.on.status("reconnecting");
    clearTimeout(this.retry);
    // Another try may be waiting for its ticket: only the latest one counts.
    const turn = (this.turn = (this.turn ?? 0) + 1);
    this.retry = setTimeout(async () => {
      const ticket = await this.ask();
      if (this.over || turn !== this.turn) return;
      if (!ticket.error) this.open(ticket);
      else if (PASSING.includes(ticket.error)) this.comeBack();
      else this.giveUp(ticket.error);
    }, Math.min(8_000, 300 + since / 2));
  }

  /** A phone that changes networks is not told that its old connection is dead. */
  check(silence) {
    if (!this.ws || !this.beats || Date.now() - this.heardAt < silence) return;
    const ws = this.ws;
    this.ended(true);
    ws.close();
  }

  /** The page went to the background, or came back from there: iPhone stops it in between. */
  shown() {
    if (document.hidden) {
      this.hiddenAt = Date.now();
      this.held = false;
      return;
    }
    const gone = Date.now() - (this.hiddenAt ?? Date.now());
    if (gone > AWAY_MS) return this.giveUp("away");
    this.ctx?.resume().catch(() => {});
    if (!this.toned && (!this.track || this.track.readyState === "ended" || this.track.muted)) this.reopenMic();
    // The time in the background was no time to try.
    if (this.lostAt !== null) {
      this.lostAt = Date.now();
      if (!this.ws) this.comeBack();
    } else {
      // Nothing was heard because we were stopped. A living connection says something within 5 seconds.
      this.heardAt = Date.now();
      setTimeout(() => this.check(RECHECK_MS), RECHECK_MS + 50);
    }
  }

  giveUp(code) {
    if (this.over) return;
    this.stop();
    this.on.status("ended", code);
  }

  leave() {
    this.giveUp("");
  }

  stop() {
    this.over = true;
    clearInterval(this.watch);
    clearTimeout(this.retry);
    clearTimeout(this.expiry);
    document.removeEventListener("visibilitychange", this.onShown);
    const ws = this.ws;
    this.ws = null;
    ws?.close();
    this.track?.stop();
    this.toned?.stop();
    if (this.encoder?.state === "configured") this.encoder.close();
    this.decoders.forEach(({ dec }) => dec.state !== "closed" && dec.close());
    this.decoders.clear();
    this.ctx?.close().catch(() => {});
    if (navigator.audioSession) navigator.audioSession.type = "auto";
  }

  // ───────────────────────── what we ask for ─────────────────────────

  send(msg) {
    if (this.ws?.readyState !== WebSocket.OPEN || !this.up) return false;
    this.ws.send(JSON.stringify(msg));
    return true;
  }

  join(channel, password) {
    if (password) this.roomPasswords.set(channel, password);
    this.returnUntil = 0; // they decided otherwise
    this.send({ t: "move", channel, password });
  }

  /** `target`: channel, private or poke. False if it can't be sent now. */
  write(target, text, to) {
    return this.send({ t: "chat", target, text, to });
  }

  setMuted(muted, deaf) {
    this.muted = muted;
    this.deaf = deaf;
    this.out?.port.postMessage({ muted: deaf });
    this.send({ t: "mute", input: muted, output: deaf });
  }

  setAway(on) {
    this.away = on;
    this.send({ t: "away", on });
  }

  hold(on) {
    this.held = on;
  }

  volumeOf(name) {
    return this.volumes[name] ?? 1;
  }

  setVolume(name, volume) {
    if (volume === 1) delete this.volumes[name];
    else this.volumes[name] = volume;
    save("volumes", this.volumes);
    for (const [id, n] of this.names) if (n === name) this.out?.port.postMessage({ id, gain: volume });
  }

  // ───────────────────────── our voice ─────────────────────────

  async openMic() {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1 } });
    const [track] = stream.getAudioTracks();
    if (this.over) return track.stop();
    this.track?.stop();
    this.track = track;
    this.stream = stream;
    track.onended = () => this.track === track && !document.hidden && this.reopenMic();
  }

  plug() {
    this.source?.disconnect();
    this.source = this.ctx.createMediaStreamSource(this.stream);
    this.source.connect(this.capture);
  }

  async reopenMic() {
    if (this.over || this.opening) return;
    this.opening = true;
    try {
      await this.openMic();
      if (!this.over) this.plug();
    } catch {
      if (!this.over) this.on.notice("noMic");
    } finally {
      this.opening = false;
    }
  }

  /** For tests: a beep every other second in place of the microphone. */
  playInstead() {
    const { ctx } = this;
    const osc = (this.toned = ctx.createOscillator()), gain = ctx.createGain();
    osc.frequency.value = 440;
    gain.gain.value = 0;
    for (let i = 0; i < 600; i++) {
      gain.gain.setValueAtTime(0.3, ctx.currentTime + i * 2);
      gain.gain.setValueAtTime(0, ctx.currentTime + i * 2 + 1);
    }
    osc.connect(gain).connect(this.capture);
    osc.start();
  }

  setupEncoder() {
    this.encoder = new AudioEncoder({
      output: (chunk) => {
        if (this.ws?.readyState !== WebSocket.OPEN || !this.up || this.ws.bufferedAmount > STUCK) return;
        const packet = new Uint8Array(chunk.byteLength);
        chunk.copyTo(packet);
        this.ws.send(packet);
        this.stats.sent++;
      },
      error: (e) => {
        console.error("encoder", e);
        if (!this.over) this.setupEncoder();
      },
    });
    // What TeamSpeak calls "Opus Voice".
    this.encoder.configure({ codec: "opus", sampleRate: RATE, numberOfChannels: 1, bitrate: 40_000, opus: { frameDuration: 20_000, application: "voip" } });
  }

  frame(samples, rms) {
    this.level = this.level * 0.6 + rms * 0.4;
    const now = performance.now();
    if (rms >= this.threshold) this.loudAt = now;
    const open = !this.muted && this.up && (this.mode === "ptt" ? this.held : this.mode === "open" || now - this.loudAt < HANGOVER_MS);
    if (open) {
      if (!this.sending) {
        this.sending = true;
        this.tellVoices();
      }
      // Pressing a button is no word that was cut off.
      if (this.mode === "vad") this.before.forEach((b) => this.encode(b));
      this.before.length = 0;
      this.encode(samples);
      return;
    }
    if (this.muted) this.before.length = 0;
    else if (this.before.push(samples) > BEFORE) this.before.shift();
    if (!this.sending) return;
    this.sending = false;
    this.tellVoices();
    // Nothing means that we stopped talking. It goes behind what is still being encoded.
    this.encoder.flush().then(() => !this.sending && this.up && this.ws?.readyState === WebSocket.OPEN && this.ws.send(new Uint8Array(0)), () => {});
  }

  encode(samples) {
    if (this.encoder.state !== "configured") return;
    const data = new AudioData({ format: "f32-planar", sampleRate: RATE, numberOfFrames: FRAME, numberOfChannels: 1, timestamp: this.stamp, data: samples });
    this.stamp += 20_000;
    this.encoder.encode(data);
    data.close();
  }

  // ───────────────────────── their voices ─────────────────────────

  /** [who: u16][codec: 4 voice, 5 music][Opus]. Without Opus they stopped talking. */
  heard(packet) {
    if (packet.length < 3) return;
    const id = (packet[0] << 8) | packet[1];
    if (packet.length === 3) {
      if (this.voices.delete(id)) this.tellVoices();
      const d = this.decoders.get(id);
      d?.dec.flush().then(() => this.out?.port.postMessage({ end: id }), () => {});
      return;
    }
    this.stats.heard++;
    const talks = this.voices.has(id);
    this.voices.set(id, performance.now());
    if (!talks) {
      this.tellVoices();
      this.expire();
    }
    if (this.deaf || document.hidden && this.ctx.state !== "running") return;
    this.decoder(id, packet[2] === 5 ? 2 : 1).decode(new EncodedAudioChunk({ type: "key", timestamp: (this.stamp2 = (this.stamp2 ?? 0) + 20_000), data: packet.subarray(3) }));
  }

  decoder(id, channels) {
    const known = this.decoders.get(id);
    if (known?.channels === channels && known.dec.state === "configured") return known.dec;
    if (known && known.dec.state !== "closed") known.dec.close();
    const dec = new AudioDecoder({
      output: (audio) => {
        const n = audio.numberOfFrames, pcm = new Float32Array(n);
        audio.copyTo(pcm, { planeIndex: 0, format: "f32-planar" });
        if (audio.numberOfChannels === 2) {
          const right = new Float32Array(n);
          audio.copyTo(right, { planeIndex: 1, format: "f32-planar" });
          for (let i = 0; i < n; i++) pcm[i] = (pcm[i] + right[i]) / 2;
        }
        audio.close();
        this.stats.decoded++;
        this.out?.port.postMessage({ id, pcm }, [pcm.buffer]);
      },
      error: (e) => console.warn("decoder", id, e),
    });
    dec.configure({ codec: "opus", sampleRate: RATE, numberOfChannels: channels });
    this.decoders.set(id, { dec, channels });
    return dec;
  }

  /** Only runs while somebody talks. */
  expire() {
    if (this.expiry) return;
    this.expiry = setTimeout(() => {
      this.expiry = 0;
      const now = performance.now();
      let gone = false;
      for (const [id, at] of this.voices) if (now - at > TALK_MS) gone = this.voices.delete(id);
      if (gone) this.tellVoices();
      if (this.voices.size) this.expire();
    }, 150);
  }

  quiet() {
    this.sending = false;
    this.voices.clear();
    this.tellVoices();
  }

  tellVoices() {
    this.on.voices(this.voices, this.sending);
  }

  // ───────────────────────── what we are told ─────────────────────────

  told(m) {
    switch (m.t) {
      case "beat":
        this.beats = true;
        break;
      case "status":
        this.status(m.status);
        break;
      case "error": // the end follows
        this.failed = String(m.code);
        break;
      case "notice":
        this.on.notice(String(m.code), String(m.message));
        break;
      case "identity": // so that groups and bans stay with the person
        save("identity", m.identity);
        break;
      case "state":
        this.state(m);
        break;
      case "people": case "djs": case "done":
        this.on.manage(m);
        break;
      case "chat":
        this.on.chat({ target: m.target, from: m.from, mine: m.from_id === this.own, with: m.with, text: m.text, at: Date.now() });
        break;
    }
  }

  status(status) {
    this.up = status === "connected";
    if (this.up) {
      this.joined = true;
      // Ids are new: the old ones are somebody else now.
      this.decoders.forEach(({ dec }) => dec.state !== "closed" && dec.close());
      this.decoders.clear();
      this.names.clear();
      this.out.port.postMessage({ reset: true });
      if (this.muted || this.deaf) this.setMuted(this.muted, this.deaf);
      if (this.away) this.setAway(true);
      this.company.clear();
      this.cameAt = 0;
    }
    if (this.lostAt === null || this.up) this.on.status(status);
  }

  state(state) {
    this.own = state.own;
    const names = new Map(state.clients.map((c) => [c.id, c.name]));
    for (const [id, name] of names) if (this.names.get(id) !== name) this.out.port.postMessage({ id, gain: this.volumeOf(name) });
    for (const id of this.names.keys()) {
      if (names.has(id)) continue;
      this.out.port.postMessage({ forget: id });
      const d = this.decoders.get(id);
      if (d && d.dec.state !== "closed") d.dec.close();
      this.decoders.delete(id);
    }
    this.names = names;
    const here = state.clients.find((c) => c.id === state.own)?.channel;
    // TeamSpeak's first word comes before it has told us about ourselves and the channels.
    if (here !== undefined) this.settle(state, here);
    this.on.state(state);
  }

  /** After a lost connection, go back to where we were. */
  settle(state, here) {
    this.comeAndGo(state, here);
    const now = performance.now();
    if (this.lostAt !== null) {
      this.lostAt = null;
      this.returnUntil = this.room === here ? 0 : now + RETURN_MS;
      this.asked = false;
    }
    if (this.room !== null && this.room !== here && now < this.returnUntil) {
      // The channels come one after another, so ours may not be there yet.
      if (!this.asked && state.channels.some((c) => c.id === this.room)) {
        this.asked = true;
        this.send({ t: "move", channel: this.room, password: this.roomPasswords.get(this.room) });
      }
      return;
    }
    this.returnUntil = 0;
    this.room = here;
  }

  comeAndGo(state, here) {
    const now = performance.now();
    const company = new Set(state.clients.filter((c) => c.channel === here && c.id !== state.own).map((c) => c.id));
    if (!this.cameAt || here !== this.room) this.cameAt = now;
    else if (now - this.cameAt > SETTLE_MS) {
      if ([...company].some((id) => !this.company.has(id))) this.play("join");
      else if ([...this.company].some((id) => !company.has(id))) this.play("leave");
    }
    this.company = company;
  }

  /** Made here, so there are no files to load: [Hz, when it starts] of each note. */
  play(what) {
    if (!this.sounds || this.deaf || this.ctx?.state !== "running") return;
    const notes = { join: [[523, 0], [784, 0.09]], leave: [[784, 0], [523, 0.09]], message: [[880, 0]], poke: [[988, 0], [988, 0.14], [1319, 0.28]] }[what];
    for (const [hz, at] of notes) {
      const osc = this.ctx.createOscillator(), gain = this.ctx.createGain(), t = this.ctx.currentTime + at;
      osc.frequency.value = hz;
      gain.gain.setValueAtTime(0, t);
      gain.gain.linearRampToValueAtTime(0.09, t + 0.01);
      gain.gain.exponentialRampToValueAtTime(0.0005, t + 0.18);
      osc.connect(gain).connect(this.ctx.destination);
      osc.start(t);
      osc.stop(t + 0.2);
    }
  }
}
