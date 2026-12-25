//! G.711 μ-law at 8 kHz, the smallest audio format the realtime API accepts.

use std::f32::consts::PI;

/// 24 kHz in, 8 kHz out.
pub(crate) const RATIO: usize = 3;
const TAPS: usize = 97;
/// Speech above 4 kHz would fold back into the 8 kHz signal, so fade it out from 3.3 kHz.
const CUTOFF: f32 = 3_700.0 / 24_000.0;

/// Filters and encodes a stream. Chunk boundaries don't affect the result.
#[derive(Debug)]
pub(crate) struct Encoder {
    taps: [f32; TAPS],
    pending: Vec<f32>,
}

impl Encoder {
    pub(crate) fn new() -> Self {
        // Windowed sinc (Hamming), scaled so level speech keeps its volume.
        let mut taps = [0.0; TAPS];
        for (i, tap) in (0_u16..).zip(&mut taps) {
            let turn = f32::from(i) / 96.0;
            let x = f32::from(i) - 48.0;
            let sinc = if x.abs() < 0.5 {
                2.0 * CUTOFF
            } else {
                (2.0 * PI * CUTOFF * x).sin() / (PI * x)
            };
            *tap = sinc * 0.46_f32.mul_add(-(2.0 * PI * turn).cos(), 0.54);
        }
        let gain: f32 = taps.iter().sum();
        Self {
            taps: taps.map(|tap| tap / gain),
            pending: vec![0.0; TAPS / 2],
        }
    }

    /// Encodes every output sample whose filter window is complete.
    pub(crate) fn encode(&mut self, samples: &[i16]) -> Vec<u8> {
        self.pending.extend(samples.iter().map(|&s| f32::from(s)));
        let mut out = Vec::with_capacity(samples.len() / RATIO + 1);
        let mut start = 0;
        while let Some(window) = self.pending.get(start..start + TAPS) {
            let sum = window.iter().zip(&self.taps).map(|(s, tap)| s * tap).sum();
            out.push(ulaw(sum));
            start += RATIO;
        }
        self.pending.drain(..start);
        out
    }

    /// The last two milliseconds, still waiting for later samples.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        self.encode(&[0; TAPS / 2])
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "a float cast to i16 saturates"
)]
fn ulaw(sample: f32) -> u8 {
    let sample = sample as i16;
    let sign = if sample < 0 { 0x80 } else { 0 };
    let magnitude = sample.unsigned_abs().min(32_635) + 132;
    let exponent = 8 - magnitude.leading_zeros();
    let [mantissa, _] = (magnitude >> (exponent + 3) & 0x0F).to_le_bytes();
    let [exponent, ..] = (exponent << 4).to_le_bytes();
    !(sign | exponent | mantissa)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(byte: u8) -> f32 {
        let byte = !byte;
        let magnitude = (i32::from(byte & 0x0F) << 3) + 132 << ((byte >> 4) & 7);
        let value = f32::from(i16::try_from(magnitude - 132).unwrap());
        if byte & 0x80 == 0 { value } else { -value }
    }

    fn tone(hz: f32, len: u16) -> Vec<i16> {
        (0..len)
            .map(|i| {
                let x = (2.0 * PI * hz * f32::from(i) / 24_000.0).sin();
                crate::transcribe::pcm16(&[x * 0.5]).next().unwrap()
            })
            .collect()
    }

    fn peak(samples: &[i16]) -> f32 {
        let mut encoder = Encoder::new();
        let bytes = encoder.encode(samples);
        // Skip the filter's fade-in.
        bytes[40..]
            .iter()
            .map(|&b| decode(b).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn matches_g711_reference_values() {
        for (sample, byte) in [
            (0.0, 0xFF),
            (-1.0, 0x7F),
            (1_000.0, 0xCE),
            (-1_000.0, 0x4E),
            (32_767.0, 0x80),
            (-32_768.0, 0x00),
        ] {
            assert_eq!(ulaw(sample), byte, "{sample}");
        }
    }

    #[test]
    fn sends_a_sixth_of_the_bytes_whatever_the_chunk_size() {
        let samples = tone(440.0, 24_000);
        let mut whole = Encoder::new();
        let mut expected = whole.encode(&samples);
        expected.extend(whole.finish());
        assert_eq!(expected.len(), 8_000);
        let mut chunked = Encoder::new();
        let mut bytes = Vec::new();
        for chunk in samples.chunks(1_201) {
            bytes.extend(chunked.encode(chunk));
        }
        bytes.extend(chunked.finish());
        assert_eq!(bytes, expected);
    }

    #[test]
    fn keeps_speech_and_drops_what_would_alias() {
        let full = f32::from(i16::MAX) / 2.0;
        for hz in [200.0, 1_000.0, 3_000.0] {
            let level = peak(&tone(hz, 12_000)) / full;
            assert!((0.95..1.05).contains(&level), "{hz} Hz came out at {level}");
        }
        for hz in [4_600.0, 7_000.0, 11_000.0] {
            let level = peak(&tone(hz, 12_000)) / full;
            assert!(level < 0.01, "{hz} Hz leaked at {level}");
        }
    }
}
