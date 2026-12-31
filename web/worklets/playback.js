// Mixes everybody who talks, on the audio thread. Costs nothing while nobody does.
import { Jitter } from "./jitter.js";

class Playback extends AudioWorkletProcessor {
  constructor() {
    super();
    this.people = new Map();
    this.gains = new Map();
    this.muted = false;
    this.port.onmessage = ({ data: m }) => {
      if (m.pcm) {
        if (this.muted) return;
        let p = this.people.get(m.id);
        if (!p) this.people.set(m.id, (p = new Jitter()));
        p.push(m.pcm);
      } else if (m.end !== undefined) {
        this.people.get(m.end)?.end();
      } else if (m.gain !== undefined) {
        this.gains.set(m.id, m.gain);
      } else if (m.muted !== undefined) {
        this.muted = m.muted;
        if (m.muted) this.people.clear();
      } else if (m.forget !== undefined) {
        this.people.delete(m.forget);
        this.gains.delete(m.forget);
      } else if (m.reset) {
        this.people.clear();
        this.gains.clear();
      }
    };
  }

  process(_, outputs) {
    const out = outputs[0][0];
    if (!out || !this.people.size) return true;
    for (const [id, p] of this.people) p.mix(out, this.gains.get(id) ?? 1);
    // Several who are loud at once must not crackle: bent over, not cut off.
    for (let i = 0; i < out.length; i++) {
      const v = out[i], a = Math.abs(v);
      if (a > 0.8) out[i] = Math.sign(v) * (0.8 + 0.2 * Math.tanh((a - 0.8) / 0.2));
    }
    for (let c = 1; c < outputs[0].length; c++) outputs[0][c].set(out);
    return true;
  }
}

registerProcessor("playback", Playback);
