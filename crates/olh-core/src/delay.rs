//! A multichannel delay line: the recent past of a signal, readable at any
//! delay up to its capacity.
//!
//! Used on the audio thread for latency compensation (a source's history,
//! read by each route at its own delay) and for keeping a bypassed plugin's
//! latency (its dry signal, delayed by as much as the plugin delays its
//! own). Everything is allocated up front; nothing allocates while audio
//! runs.

use crate::buffer::AudioBuffer;

/// The delay a history is made for at least, so a later, larger delay
/// rarely needs a new one: 8192 samples is 170 ms at 48 kHz.
pub const MIN_CAPACITY: usize = 8_192;

pub struct DelayLine {
    channels: Vec<Vec<f32>>,
    mask: usize,
    /// Where the next sample goes; counts up forever and wraps through the
    /// mask.
    write: usize,
    /// Frames in the block pushed last.
    frames: usize,
}

impl DelayLine {
    /// A delay line for `channels` channels that can delay by at least
    /// `max_delay` samples in blocks of up to `max_block`.
    pub fn new(channels: usize, max_delay: usize, max_block: usize) -> Self {
        let capacity = (max_delay + max_block).max(2).next_power_of_two();
        Self {
            channels: vec![vec![0.0; capacity]; channels],
            mask: capacity - 1,
            write: 0,
            frames: 0,
        }
    }

    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// The longest delay that can be read back from a block of `max_block`.
    pub fn max_delay(&self, max_block: usize) -> usize {
        (self.mask + 1).saturating_sub(max_block)
    }

    /// Add the next block, every channel of it.
    pub fn push(&mut self, audio: &AudioBuffer) {
        let frames = audio.frames();
        for (line, samples) in self.channels.iter_mut().zip(audio.iter()) {
            Self::write(line, self.mask, self.write, samples);
        }
        self.advance(frames);
    }

    /// Add the next block of a one-channel line.
    pub fn push_channel(&mut self, samples: &[f32]) {
        if let Some(line) = self.channels.first_mut() {
            Self::write(line, self.mask, self.write, samples);
        }
        self.advance(samples.len());
    }

    fn write(line: &mut [f32], mask: usize, start: usize, samples: &[f32]) {
        for (i, s) in samples.iter().enumerate() {
            line[(start + i) & mask] = *s;
        }
    }

    fn advance(&mut self, frames: usize) {
        self.write = self.write.wrapping_add(frames);
        self.frames = frames;
    }

    /// Sample `i` of the block pushed last, as it was `delay` samples
    /// earlier.
    #[inline]
    fn tap(&self, channel: &[f32], i: usize, delay: usize) -> f32 {
        let start = self.write.wrapping_sub(self.frames);
        channel[start.wrapping_add(i).wrapping_sub(delay) & self.mask]
    }

    /// The block pushed last, `delay` samples late, into `out`.
    pub fn read(&self, channel: usize, out: &mut [f32], delay: usize) {
        let line = &self.channels[channel];
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.tap(line, i, delay);
        }
    }

    /// `dst += gain * (the block pushed last, delay samples late)`.
    pub fn add_scaled(&self, channel: usize, dst: &mut [f32], delay: usize, gain: f32) {
        let line = &self.channels[channel];
        for (i, d) in dst.iter_mut().enumerate() {
            *d += gain * self.tap(line, i, delay);
        }
    }

    /// Like [`add_scaled`](Self::add_scaled) while the delay changes from
    /// `from` to `to`: sample `i` of the block is `fade_start + i` samples
    /// into a crossfade `fade_len` long, so a change of delay never clicks.
    #[allow(clippy::too_many_arguments)]
    pub fn add_crossfaded(
        &self,
        channel: usize,
        dst: &mut [f32],
        from: usize,
        to: usize,
        gain: f32,
        fade_start: usize,
        fade_len: usize,
    ) {
        let line = &self.channels[channel];
        let fade_len = fade_len.max(1);
        for (i, d) in dst.iter_mut().enumerate() {
            let t = ((fade_start + i) as f32 / fade_len as f32).min(1.0);
            let old = self.tap(line, i, from);
            let new = self.tap(line, i, to);
            *d += gain * (old + (new - old) * t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(values: &[f32]) -> AudioBuffer {
        let mut buffer = AudioBuffer::new(1, values.len());
        buffer.channel_mut(0).copy_from_slice(values);
        buffer
    }

    #[test]
    fn a_signal_comes_back_as_late_as_asked() {
        let mut line = DelayLine::new(1, 5, 4);
        let mut out = [0.0; 4];
        line.push(&block(&[1.0, 2.0, 3.0, 4.0]));
        line.read(0, &mut out, 0);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
        line.read(0, &mut out, 2);
        // Before the first block there was silence.
        assert_eq!(out, [0.0, 0.0, 1.0, 2.0]);
        line.push(&block(&[5.0, 6.0, 7.0, 8.0]));
        line.read(0, &mut out, 5);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0]);
        line.read(0, &mut out, 3);
        assert_eq!(out, [2.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn it_wraps_round_without_losing_its_place() {
        let mut line = DelayLine::new(1, 3, 4);
        assert!(line.max_delay(4) >= 3);
        let mut out = [0.0; 4];
        for start in (0..400).step_by(4) {
            let values: Vec<f32> = (start..start + 4).map(|v| v as f32).collect();
            line.push(&block(&values));
            line.read(0, &mut out, 3);
            let expected: Vec<f32> = (start..start + 4)
                .map(|v| if v >= 3 { (v - 3) as f32 } else { 0.0 })
                .collect();
            assert_eq!(out.to_vec(), expected);
        }
    }

    #[test]
    fn a_change_of_delay_is_crossfaded() {
        let mut line = DelayLine::new(1, 8, 4);
        for _ in 0..4 {
            line.push(&block(&[1.0; 4]));
        }
        // A step at the newest samples: old taps see 1, new taps see 3.
        line.push(&block(&[3.0; 4]));
        let mut dst = [0.0; 4];
        line.add_crossfaded(0, &mut dst, 6, 0, 1.0, 0, 4);
        assert_eq!(dst, [1.0, 1.5, 2.0, 2.5]);
        // Past the end of the fade it is the new delay alone.
        let mut dst = [0.0; 4];
        line.add_crossfaded(0, &mut dst, 6, 0, 0.5, 8, 4);
        assert_eq!(dst, [1.5; 4]);
    }

    #[test]
    fn mono_and_wider_lines_take_their_channels_in_order() {
        let mut line = DelayLine::new(2, 0, 2);
        let mut stereo = AudioBuffer::new(2, 2);
        stereo.channel_mut(0).copy_from_slice(&[1.0, 2.0]);
        stereo.channel_mut(1).copy_from_slice(&[3.0, 4.0]);
        line.push(&stereo);
        let mut out = [0.0; 2];
        line.read(1, &mut out, 0);
        assert_eq!(out, [3.0, 4.0]);
        let mut mono = DelayLine::new(1, 0, 2);
        mono.push_channel(&[7.0, 8.0]);
        mono.read(0, &mut out, 0);
        assert_eq!(out, [7.0, 8.0]);
        assert_eq!(line.channels(), 2);
    }
}
