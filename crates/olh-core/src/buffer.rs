//! Planar audio buffers used on the audio thread.

/// A fixed-capacity, planar (one slice per channel) block of `f32` audio.
///
/// The storage is allocated once, off the audio thread; on the audio thread
/// only [`set_frames`](Self::set_frames) is used to select how much of it is
/// valid for the current block.
#[derive(Debug, Clone)]
pub struct AudioBuffer {
    data: Vec<f32>,
    channels: usize,
    capacity: usize,
    frames: usize,
}

impl AudioBuffer {
    /// Allocate a zeroed buffer of `channels` × `capacity` frames.
    pub fn new(channels: usize, capacity: usize) -> Self {
        Self {
            data: vec![0.0; channels * capacity],
            channels,
            capacity,
            frames: capacity,
        }
    }

    #[inline]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Number of valid frames in the current block.
    #[inline]
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Maximum number of frames this buffer can hold.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Set the number of valid frames for the current block.
    ///
    /// # Panics
    /// Panics if `frames` exceeds the capacity.
    #[inline]
    pub fn set_frames(&mut self, frames: usize) {
        assert!(frames <= self.capacity, "block larger than buffer capacity");
        self.frames = frames;
    }

    #[inline]
    pub fn channel(&self, channel: usize) -> &[f32] {
        let start = channel * self.capacity;
        &self.data[start..start + self.frames]
    }

    #[inline]
    pub fn channel_mut(&mut self, channel: usize) -> &mut [f32] {
        let start = channel * self.capacity;
        &mut self.data[start..start + self.frames]
    }

    /// Raw pointer to the start of a channel, for handing to plugin APIs.
    /// Valid for `capacity()` frames.
    #[inline]
    pub fn channel_ptr(&mut self, channel: usize) -> *mut f32 {
        assert!(channel < self.channels);
        // SAFETY: bounds asserted above.
        unsafe { self.data.as_mut_ptr().add(channel * self.capacity) }
    }

    /// Iterate over the valid part of every channel.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &[f32]> {
        let frames = self.frames;
        self.data
            .chunks_exact(self.capacity.max(1))
            .take(self.channels)
            .map(move |c| &c[..frames])
    }

    /// Iterate mutably over the valid part of every channel.
    #[inline]
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut [f32]> {
        let frames = self.frames;
        self.data
            .chunks_exact_mut(self.capacity.max(1))
            .take(self.channels)
            .map(move |c| &mut c[..frames])
    }

    /// Zero the valid part of every channel.
    #[inline]
    pub fn clear(&mut self) {
        for ch in self.iter_mut() {
            ch.fill(0.0);
        }
    }

    /// Zero one channel.
    #[inline]
    pub fn clear_channel(&mut self, channel: usize) {
        self.channel_mut(channel).fill(0.0);
    }

    /// Copy the block from `other`. Both buffers must have the same channel
    /// count; the frame count is taken from `other`.
    #[inline]
    pub fn copy_from(&mut self, other: &AudioBuffer) {
        debug_assert_eq!(self.channels, other.channels);
        self.set_frames(other.frames);
        for (dst, src) in self.iter_mut().zip(other.iter()) {
            dst.copy_from_slice(src);
        }
    }

    /// Copy one channel within the buffer.
    #[inline]
    pub fn copy_channel_within(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        assert!(from < self.channels && to < self.channels);
        let cap = self.capacity;
        let frames = self.frames;
        self.data
            .copy_within(from * cap..from * cap + frames, to * cap);
    }

    /// Absolute peak of one channel in the current block.
    #[inline]
    pub fn peak(&self, channel: usize) -> f32 {
        peak(self.channel(channel))
    }
}

/// Absolute peak of a slice.
#[inline]
pub fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()))
}

/// `dst += src * gain`
#[inline]
pub fn add_scaled(dst: &mut [f32], src: &[f32], gain: f32) {
    if gain == 1.0 {
        for (d, s) in dst.iter_mut().zip(src) {
            *d += *s;
        }
    } else if gain != 0.0 {
        for (d, s) in dst.iter_mut().zip(src) {
            *d += *s * gain;
        }
    }
}

/// Multiply by a gain that moves linearly from `from` to `to` across the block.
#[inline]
pub fn apply_gain_ramp(samples: &mut [f32], from: f32, to: f32) {
    if samples.is_empty() {
        return;
    }
    if from == to {
        if from != 1.0 {
            for s in samples.iter_mut() {
                *s *= from;
            }
        }
        return;
    }
    let step = (to - from) / samples.len() as f32;
    let mut gain = from;
    for s in samples.iter_mut() {
        gain += step;
        *s *= gain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_independent() {
        let mut buf = AudioBuffer::new(3, 8);
        buf.set_frames(4);
        buf.channel_mut(1).fill(1.0);
        assert_eq!(buf.channel(0), &[0.0; 4]);
        assert_eq!(buf.channel(1), &[1.0; 4]);
        assert_eq!(buf.channel(2), &[0.0; 4]);
        assert_eq!(buf.iter().count(), 3);
        buf.copy_channel_within(1, 2);
        assert_eq!(buf.channel(2), &[1.0; 4]);
        assert_eq!(buf.peak(2), 1.0);
    }

    #[test]
    fn zero_channel_buffer_is_harmless() {
        let mut buf = AudioBuffer::new(0, 16);
        buf.set_frames(16);
        buf.clear();
        assert_eq!(buf.iter().count(), 0);
        let mut empty = AudioBuffer::new(2, 0);
        empty.clear();
        assert_eq!(empty.frames(), 0);
    }

    #[test]
    fn gain_ramp_reaches_target() {
        let mut s = [1.0_f32; 4];
        apply_gain_ramp(&mut s, 0.0, 1.0);
        assert_eq!(s, [0.25, 0.5, 0.75, 1.0]);
        let mut s = [1.0_f32; 4];
        apply_gain_ramp(&mut s, 0.5, 0.5);
        assert_eq!(s, [0.5; 4]);
    }

    #[test]
    fn add_scaled_mixes() {
        let mut d = [1.0_f32; 3];
        add_scaled(&mut d, &[1.0, 2.0, 3.0], 0.5);
        assert_eq!(d, [1.5, 2.0, 2.5]);
        add_scaled(&mut d, &[1.0, 1.0, 1.0], 0.0);
        assert_eq!(d, [1.5, 2.0, 2.5]);
    }
}
