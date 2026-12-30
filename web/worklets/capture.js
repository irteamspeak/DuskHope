// Collects the microphone into frames of 20 ms (960 samples at 48 kHz), each with how loud it is.
const FRAME = 960;

class Capture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.frame = new Float32Array(FRAME);
    this.at = 0;
  }

  process(inputs) {
    const input = inputs[0]?.[0];
    if (!input) return true;
    for (let from = 0; from < input.length; ) {
      const n = Math.min(FRAME - this.at, input.length - from);
      this.frame.set(input.subarray(from, from + n), this.at);
      this.at += n;
      from += n;
      if (this.at === FRAME) {
        let sum = 0;
        for (let i = 0; i < FRAME; i++) sum += this.frame[i] * this.frame[i];
        this.port.postMessage({ samples: this.frame, rms: Math.sqrt(sum / FRAME) }, [this.frame.buffer]);
        this.frame = new Float32Array(FRAME);
        this.at = 0;
      }
    }
    return true;
  }
}

registerProcessor("capture", Capture);
