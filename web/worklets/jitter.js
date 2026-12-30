// What was heard of one person but not played yet. How much is kept back follows the connection: voice comes over
// TCP, so on a bad mobile line it stops for a moment and then arrives all at once.

const MS = 48; // samples
export const LEAST = 60 * MS;
export const MOST = 300 * MS;
const STEP = 40 * MS;
/** After this long without a gap, wait a little less. */
const CALM = 10_000 * MS;
/** Against a click, where sound begins. */
const FADE = 5 * MS;
const ROOM = 1 << 16; // 1.4 s

export class Jitter {
  constructor() {
    this.ring = new Float32Array(ROOM);
    this.from = 0;
    this.queued = 0;
    /** How much has to be there before it starts. */
    this.want = LEAST;
    this.playing = false;
    this.calm = 0;
    this.faded = FADE;
    /** The person went on talking, as far as we know. */
    this.talking = false;
  }

  push(samples) {
    this.talking = true;
    // Far more than we want to keep back: skip to what is new, or everybody would be heard late from now on.
    const most = Math.min(this.want * 2 + STEP * 2, ROOM - samples.length);
    if (this.queued + samples.length > most) {
      const skip = Math.min(this.queued, this.queued + samples.length - this.want);
      this.from = (this.from + skip) % ROOM;
      this.queued -= skip;
      this.faded = 0;
    }
    const at = (this.from + this.queued) % ROOM;
    const first = Math.min(samples.length, ROOM - at);
    this.ring.set(samples.subarray(0, first), at);
    this.ring.set(samples.subarray(first), 0);
    this.queued += samples.length;
    if (!this.playing && this.queued >= this.want) this.start();
  }

  start() {
    this.playing = true;
    this.faded = 0;
  }

  /** They stopped talking: play the rest, even if it is little. */
  end() {
    this.talking = false;
    if (!this.playing && this.queued) this.start();
  }

  /** Adds what comes next to `out`. */
  mix(out, gain) {
    if (!this.playing) return;
    const n = Math.min(out.length, this.queued);
    for (let i = 0; i < n; i++) {
      const fade = this.faded < FADE ? this.faded++ / FADE : 1;
      out[i] += this.ring[(this.from + i) % ROOM] * gain * fade;
    }
    this.from = (this.from + n) % ROOM;
    this.queued -= n;
    this.calm += n;
    if (n < out.length) {
      this.playing = false;
      // It ran dry in the middle of a word: keep more back from now on.
      if (this.talking) {
        this.want = Math.min(MOST, this.want + STEP);
        this.calm = 0;
      }
    } else if (this.calm > CALM) {
      this.want = Math.max(LEAST, this.want - STEP / 2);
      this.calm = 0;
    }
  }
}
