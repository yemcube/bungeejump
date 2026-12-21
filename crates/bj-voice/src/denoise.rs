//! Room-noise removal for the 16 kHz microphone stream: RNNoise (the pure-Rust `nnnoiseless` port),
//! which runs at 48 kHz on 10 ms frames. Fans, hum, traffic, keyboard and the hiss of cheap
//! microphones are taken out before the speech detector sees the sound, so they do not open a
//! "sentence". Voices are kept: other people talking still reach the detector (the level gate and
//! the speakers check deal with those).

use nnnoiseless::DenoiseState;

/// 10 ms at 16 kHz.
const IN: usize = 160;
/// 10 ms at 48 kHz (RNNoise's frame).
const OUT: usize = DenoiseState::FRAME_SIZE;

pub struct Denoiser {
    st: Box<DenoiseState<'static>>,
    pending: Vec<f32>,
    prev: f32,
    up: Vec<f32>,
    down: Vec<f32>,
    /// RNNoise's own voice probability for the last 10 ms frame.
    pub voice: f32,
}

impl Default for Denoiser {
    fn default() -> Self {
        Denoiser { st: DenoiseState::new(), pending: Vec::new(), prev: 0.0, up: vec![0.0; OUT], down: vec![0.0; OUT], voice: 0.0 }
    }
}

impl Denoiser {
    /// Feed 16 kHz samples; returns the cleaned samples for every full 10 ms frame so far (the
    /// rest waits for the next call), with RNNoise's voice probability per frame.
    pub fn push(&mut self, samples: &[f32]) -> (Vec<f32>, Vec<f32>) {
        self.pending.extend_from_slice(samples);
        let frames = self.pending.len() / IN;
        let mut out = Vec::with_capacity(frames * IN);
        let mut voice = Vec::with_capacity(frames);
        for f in 0..frames {
            let x = &self.pending[f * IN..(f + 1) * IN];
            // 16 -> 48 kHz: straight lines between samples (speech is below 8 kHz; RNNoise treats the
            // small images above it as noise, and the way down averages them out).
            for (i, &s) in x.iter().enumerate() {
                for k in 0..3 {
                    self.up[i * 3 + k] = (self.prev + (s - self.prev) * (k as f32 + 1.0) / 3.0) * 32768.0;
                }
                self.prev = s;
            }
            self.voice = self.st.process_frame(&mut self.down, &self.up);
            voice.push(self.voice);
            out.extend(self.down.chunks(3).map(|c| (c[0] + c[1] + c[2]) / (3.0 * 32768.0)));
        }
        self.pending.drain(..frames * IN);
        (out, voice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }

    #[test]
    fn steady_noise_is_taken_out_and_length_is_kept() {
        // Brown noise (like a fan or traffic), 2 s.
        let mut d = Denoiser::default();
        let (mut b, mut seed) = (0.0f32, 12345u32);
        let noise: Vec<f32> = (0..32_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let w = (seed >> 16) as f32 / 32768.0 - 1.0;
                b = 0.98 * b + w * 0.02;
                b
            })
            .collect();
        let mut out = Vec::new();
        for c in noise.chunks(512) {
            out.extend(d.push(c).0);
        }
        assert_eq!(out.len(), noise.len() / IN * IN);
        // After it has learned the noise (first second), it is much quieter.
        assert!(rms(&out[16_000..]) < rms(&noise[16_000..]) * 0.5, "{} vs {}", rms(&out[16_000..]), rms(&noise[16_000..]));
    }
}
