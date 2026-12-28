//! What both the app and the server do with sound.

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Polyphase windowed-sinc filter that converts between sample rates.
pub struct Filter {
    /// Output sample n sits at input position n * step / phases.
    pub step: usize,
    pub phases: usize,
    pub taps: usize,
    kernel: Vec<f32>,
}

impl Filter {
    pub fn new(from: u32, to: u32) -> Self {
        if from == to {
            return Self { step: 1, phases: 1, taps: 1, kernel: vec![1.0] };
        }
        let g = gcd(from as usize, to as usize);
        let (step, phases) = (from as usize / g, to as usize / g);
        // When downsampling, cut everything the lower rate cannot carry, or it would alias.
        let cutoff = (to as f64 / from as f64).min(1.0) * 0.95;
        let half = (16.0 / cutoff).ceil() as usize;
        let taps = half * 2;
        let mut kernel = Vec::with_capacity(phases * taps);
        for p in 0..phases {
            let start = kernel.len();
            for k in 0..taps {
                let d = k as f64 - (half - 1) as f64 - p as f64 / phases as f64;
                let x = std::f64::consts::PI * cutoff * d;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                let window = 0.5 + 0.5 * (std::f64::consts::PI * d / half as f64).cos();
                kernel.push((sinc * window) as f32);
            }
            let sum: f32 = kernel[start..].iter().sum();
            kernel[start..].iter_mut().for_each(|v| *v /= sum);
        }
        Self { step, phases, taps, kernel }
    }

    pub fn phase(&self, p: usize) -> &[f32] {
        &self.kernel[p * self.taps..][..self.taps]
    }
}

/// Converts a live signal of `C` channels, under 1 ms late.
pub struct Resampler<const C: usize> {
    filter: Filter,
    buf: Vec<[f32; C]>,
    at: usize,
    phase: usize,
}

impl<const C: usize> Resampler<C> {
    pub fn new(from: u32, to: u32) -> Self {
        Self { filter: Filter::new(from, to), buf: Vec::new(), at: 0, phase: 0 }
    }

    pub fn push(&mut self, input: impl Iterator<Item = [f32; C]>) {
        let used = self.at.min(self.buf.len());
        self.buf.drain(..used);
        self.at -= used;
        self.buf.extend(input);
    }

    /// The next output sample, `None` when it needs more input.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<[f32; C]> {
        let window = self.buf.get(self.at..self.at + self.filter.taps)?;
        let mut out = [0f32; C];
        for (h, s) in self.filter.phase(self.phase).iter().zip(window) {
            for c in 0..C {
                out[c] += h * s[c];
            }
        }
        self.phase += self.filter.step;
        self.at += self.phase / self.filter.phases;
        self.phase %= self.filter.phases;
        Some(out)
    }
}

/// Keep a mix within -1..1 by rounding off the peaks instead of cutting them, which crackles.
pub fn limit(s: f32) -> f32 {
    const KNEE: f32 = 0.7;
    if s.abs() <= KNEE {
        return s;
    }
    s.signum() * (KNEE + (1.0 - KNEE) * ((s.abs() - KNEE) / (1.0 - KNEE)).tanh())
}
