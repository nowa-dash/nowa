//! Spectrum analyzer of what's playing. The monitor copies what the speakers play into [`Recent`], and
//! [`Spectrum::bands`] measures frequency bands over the latest window of it.
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const BANDS: usize = 16;
const WINDOW: usize = 2048;
/// Band edges, log spaced like the bars on a real analyzer.
const LOW_HZ: f32 = 50.0;
const HIGH_HZ: f32 = 16_000.0;
/// Band levels from FLOOR_DB to CEIL_DB (dB below full scale) fill the bar. Tuned on real music so bars
/// swing over their whole height instead of hovering in the middle.
const FLOOR_DB: f32 = -42.0;
const CEIL_DB: f32 = -6.0;

/// The latest mono samples played, at most `WINDOW`.
#[derive(Default)]
pub(crate) struct Recent {
    samples: VecDeque<f32>,
    rate: u32,
}

impl Recent {
    pub(crate) fn push(&mut self, samples: impl IntoIterator<Item = f32>, rate: u32) {
        self.rate = rate;
        self.samples.extend(samples);
        let extra = self.samples.len().saturating_sub(WINDOW);
        self.samples.drain(..extra);
    }
}

pub struct Spectrum {
    recent: Arc<Mutex<Recent>>,
    fft: Arc<dyn RealToComplex<f32>>,
    hann: Vec<f32>,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
}

impl Spectrum {
    pub(crate) fn new(recent: Arc<Mutex<Recent>>) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
        let hann = (0..WINDOW)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos())
            .collect();
        Self {
            recent,
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            fft,
            hann,
        }
    }

    /// Levels from 0 to 1 of each band of what's playing right now; all 0 when nothing is.
    pub fn bands(&mut self) -> [f32; BANDS] {
        let rate = {
            let recent = self.recent.lock().unwrap();
            if recent.samples.len() < WINDOW {
                return [0.0; BANDS];
            }
            for ((x, s), w) in self.input.iter_mut().zip(&recent.samples).zip(&self.hann) {
                *x = s * w;
            }
            recent.rate
        };
        if self.fft.process(&mut self.input, &mut self.output).is_err() {
            return [0.0; BANDS];
        }
        levels(&self.output, rate)
    }
}

fn levels(spectrum: &[Complex<f32>], rate: u32) -> [f32; BANDS] {
    let bin_hz = rate as f32 / WINDOW as f32;
    // a full-scale sine lands at WINDOW/4 in one bin with a Hann window: that's 0 dB
    let full_scale = (WINDOW as f32 / 4.0).powi(2);
    std::array::from_fn(|b| {
        let lo = (edge(b) / bin_hz).round() as usize;
        let hi = ((edge(b + 1) / bin_hz).round() as usize)
            .max(lo + 1)
            .min(spectrum.len());
        let power: f32 = spectrum[lo..hi].iter().map(|c| c.norm_sqr()).sum();
        let db = 10.0 * (power / full_scale + 1e-12).log10();
        ((db - FLOOR_DB) / (CEIL_DB - FLOOR_DB)).clamp(0.0, 1.0)
    })
}

/// Lower edge of band `b` in Hz.
fn edge(b: usize) -> f32 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf(b as f32 / BANDS as f32)
}
