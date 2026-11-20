//! A recording of DSP load over time.
//!
//! The audio thread times every block it processes. Instead of only showing
//! the latest value, the engine keeps a timeline of it, so that a spike that
//! happened while nobody was looking — during a song, a snapshot recall, a
//! changeover — can still be found afterwards.
//!
//! Recording happens on the audio thread, not by sampling from the
//! interface: the interface can be busy (a file dialog, a plugin scan) at
//! exactly the moment something interesting happens.
//!
//! * [`LoadMeter`] lives on the audio thread. It folds block timings into
//!   fixed-length buckets and pushes one [`LoadSample`] per bucket into a
//!   lock-free queue.
//! * [`LoadHistory`] lives on the control thread. It turns samples into
//!   wall-clock [`LoadPoint`]s, keeps them for a whole show day, and holds
//!   [`LoadMarker`]s for the events worth correlating load with.

use std::collections::VecDeque;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rtrb::Producer;

/// Length of one recorded bucket in seconds of audio.
pub const BUCKET_SECONDS: f64 = 0.1;

/// Points kept by default: twelve hours at ten per second.
pub const DEFAULT_CAPACITY: usize = 12 * 60 * 60 * 10;

/// Markers kept by default.
const MARKER_CAPACITY: usize = 20_000;

/// One bucket as measured on the audio thread.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoadSample {
    /// When the bucket ended.
    pub at: Instant,
    pub average: f32,
    pub peak: f32,
}

/// Accumulates block timings on the audio thread.
pub(crate) struct LoadMeter {
    /// Processing time accumulated in the current bucket, in seconds.
    busy: f64,
    /// Audio time accumulated in the current bucket, in seconds.
    audio: f64,
    peak: f32,
    samples: Producer<LoadSample>,
}

impl LoadMeter {
    pub fn new(samples: Producer<LoadSample>) -> Self {
        Self {
            busy: 0.0,
            audio: 0.0,
            peak: 0.0,
            samples,
        }
    }

    /// Record one processed block: it took `busy` seconds to produce
    /// `duration` seconds of audio, finishing at `now`.
    #[inline]
    pub fn record(&mut self, busy: f64, duration: f64, now: Instant) {
        if duration <= 0.0 {
            return;
        }
        self.busy += busy;
        self.audio += duration;
        self.peak = self.peak.max((busy / duration) as f32);
        if self.audio >= BUCKET_SECONDS {
            let sample = LoadSample {
                at: now,
                average: (self.busy / self.audio) as f32,
                peak: self.peak,
            };
            // If the control thread is not draining the queue, keep
            // accumulating: the next sample then covers the whole stretch,
            // so a stall costs time resolution but never hides a peak.
            if self.samples.push(sample).is_ok() {
                self.busy = 0.0;
                self.audio = 0.0;
                self.peak = 0.0;
            }
        }
    }
}

/// DSP load over one bucket of time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoadPoint {
    /// End of the bucket, in seconds since the UNIX epoch.
    pub time: f64,
    /// Processing time divided by audio time over the bucket (1.0 = 100 %).
    pub average: f32,
    /// The worst single block in the bucket.
    pub peak: f32,
}

/// What a marker on the timeline stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkerKind {
    /// The audio engine (re)started.
    AudioStarted,
    /// The audio device reported that processing was too slow.
    Dropout,
    /// A snapshot was recalled.
    Snapshot,
    /// A cue was fired.
    Cue,
}

/// An event on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadMarker {
    /// Seconds since the UNIX epoch.
    pub time: f64,
    pub kind: MarkerKind,
    pub label: String,
}

/// Figures for a stretch of the timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoadSummary {
    pub average: f32,
    pub peak: f32,
    /// When the peak happened, in seconds since the UNIX epoch.
    pub peak_time: f64,
    /// Number of dropout markers in the stretch.
    pub dropouts: usize,
}

/// The recorded timeline.
pub struct LoadHistory {
    points: VecDeque<LoadPoint>,
    markers: VecDeque<LoadMarker>,
    capacity: usize,
    /// A moment known on both clocks, to place audio-thread instants on the
    /// wall clock.
    anchor: Instant,
    anchor_time: f64,
}

impl Default for LoadHistory {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl LoadHistory {
    /// A history that keeps the most recent `capacity` points.
    pub fn new(capacity: usize) -> Self {
        let anchor_time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        Self {
            points: VecDeque::new(),
            markers: VecDeque::new(),
            capacity: capacity.max(1),
            anchor: Instant::now(),
            anchor_time,
        }
    }

    /// The current time on the timeline's clock (seconds since the UNIX
    /// epoch). Derived from a monotonic clock, so it never runs backwards.
    pub fn now(&self) -> f64 {
        self.time_of(Instant::now())
    }

    fn time_of(&self, instant: Instant) -> f64 {
        self.anchor_time + instant.saturating_duration_since(self.anchor).as_secs_f64()
    }

    pub(crate) fn push(&mut self, sample: LoadSample) {
        let time = self.time_of(sample.at);
        self.push_point(LoadPoint {
            time,
            average: sample.average,
            peak: sample.peak,
        });
    }

    fn push_point(&mut self, point: LoadPoint) {
        if self.points.len() >= self.capacity {
            self.points.pop_front();
        }
        self.points.push_back(point);
    }

    /// Put a marker on the timeline at the current time.
    pub fn mark(&mut self, kind: MarkerKind, label: impl Into<String>) {
        let time = self.now();
        self.mark_at(time, kind, label.into());
    }

    fn mark_at(&mut self, time: f64, kind: MarkerKind, label: String) {
        if self.markers.len() >= MARKER_CAPACITY {
            self.markers.pop_front();
        }
        self.markers.push_back(LoadMarker { time, kind, label });
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    /// Every recorded point, oldest first.
    pub fn points(&self) -> impl ExactSizeIterator<Item = &LoadPoint> {
        self.points.iter()
    }

    /// Every marker, oldest first.
    pub fn markers(&self) -> impl ExactSizeIterator<Item = &LoadMarker> {
        self.markers.iter()
    }

    /// Time of the first and of the last recorded point.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((self.points.front()?.time, self.points.back()?.time))
    }

    /// The points with `from <= time <= to`, oldest first.
    pub fn range(&self, from: f64, to: f64) -> impl Iterator<Item = &LoadPoint> {
        let start = self.points.partition_point(|p| p.time < from);
        let end = self.points.partition_point(|p| p.time <= to);
        self.points.range(start..end.max(start))
    }

    /// The markers with `from <= time <= to`, oldest first.
    pub fn markers_in(&self, from: f64, to: f64) -> impl Iterator<Item = &LoadMarker> {
        let start = self.markers.partition_point(|m| m.time < from);
        let end = self.markers.partition_point(|m| m.time <= to);
        self.markers.range(start..end.max(start))
    }

    /// Average, peak and dropouts between `from` and `to`. `None` if nothing
    /// was recorded in that stretch.
    pub fn summary(&self, from: f64, to: f64) -> Option<LoadSummary> {
        let mut count = 0_usize;
        let mut sum = 0.0_f64;
        let mut peak = f32::MIN;
        let mut peak_time = from;
        for point in self.range(from, to) {
            count += 1;
            sum += point.average as f64;
            if point.peak > peak {
                peak = point.peak;
                peak_time = point.time;
            }
        }
        (count > 0).then(|| LoadSummary {
            average: (sum / count as f64) as f32,
            peak,
            peak_time,
            dropouts: self
                .markers_in(from, to)
                .filter(|m| m.kind == MarkerKind::Dropout)
                .count(),
        })
    }

    /// Forget everything recorded so far.
    pub fn clear(&mut self) {
        self.points.clear();
        self.markers.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rtrb::RingBuffer;

    use super::*;

    fn point(time: f64, average: f32, peak: f32) -> LoadPoint {
        LoadPoint {
            time,
            average,
            peak,
        }
    }

    #[test]
    fn the_meter_emits_one_sample_per_bucket() {
        let (tx, mut rx) = RingBuffer::new(8);
        let mut meter = LoadMeter::new(tx);
        let start = Instant::now();
        // 64-frame blocks at 48 kHz: 75 of them make exactly 100 ms.
        let block = 64.0 / 48_000.0;
        for i in 0..74 {
            let busy = if i == 30 { block * 0.9 } else { block * 0.1 };
            meter.record(busy, block, start + Duration::from_millis(i));
            assert!(rx.pop().is_err(), "no sample before the bucket is full");
        }
        meter.record(block * 0.1, block, start + Duration::from_millis(100));
        let sample = rx.pop().expect("one sample per bucket");
        // 74 blocks at 10 % and one at 90 %.
        let expected = (74.0 * 0.1 + 0.9) / 75.0;
        assert!(
            (sample.average - expected as f32).abs() < 1e-4,
            "{sample:?}"
        );
        assert!((sample.peak - 0.9).abs() < 1e-4, "{sample:?}");
        assert_eq!(sample.at, start + Duration::from_millis(100));
        assert!(rx.pop().is_err());

        // The next bucket starts from scratch.
        for i in 0..75 {
            meter.record(block * 0.2, block, start + Duration::from_millis(101 + i));
        }
        let sample = rx.pop().unwrap();
        assert!((sample.average - 0.2).abs() < 1e-4);
        assert!((sample.peak - 0.2).abs() < 1e-4);
    }

    #[test]
    fn a_stalled_reader_loses_resolution_but_never_a_peak() {
        let (tx, mut rx) = RingBuffer::new(1);
        let mut meter = LoadMeter::new(tx);
        let now = Instant::now();
        meter.record(0.01, 0.1, now); // fills the queue
        meter.record(0.08, 0.1, now); // the spike: queue full, kept
        meter.record(0.01, 0.1, now); // still full
        assert!((rx.pop().unwrap().peak - 0.1).abs() < 1e-6);
        // With room again, the next sample covers the whole stalled stretch.
        meter.record(0.01, 0.1, now);
        let merged = rx.pop().unwrap();
        assert!((merged.peak - 0.8).abs() < 1e-6, "{merged:?}");
        assert!(
            (merged.average - (0.10 / 0.3) as f32).abs() < 1e-5,
            "{merged:?}"
        );
    }

    #[test]
    fn zero_length_blocks_are_ignored() {
        let (tx, mut rx) = RingBuffer::new(4);
        let mut meter = LoadMeter::new(tx);
        meter.record(1.0, 0.0, Instant::now());
        meter.record(0.0, -1.0, Instant::now());
        assert!(rx.pop().is_err());
    }

    #[test]
    fn samples_land_on_the_wall_clock() {
        let mut history = LoadHistory::new(100);
        let before = history.now();
        history.push(LoadSample {
            at: Instant::now(),
            average: 0.25,
            peak: 0.5,
        });
        let after = history.now();
        let recorded = history.points().next().unwrap();
        assert!(recorded.time >= before && recorded.time <= after);
        assert_eq!((recorded.average, recorded.peak), (0.25, 0.5));
        // The clock is the real one, give or take.
        let system = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        assert!((history.now() - system).abs() < 5.0);
    }

    #[test]
    fn only_the_most_recent_points_are_kept() {
        let mut history = LoadHistory::new(3);
        for i in 0..10 {
            history.push_point(point(i as f64, 0.1, 0.2));
        }
        assert_eq!(history.len(), 3);
        assert_eq!(history.span(), Some((7.0, 9.0)));
        history.clear();
        assert!(history.is_empty());
        assert_eq!(history.span(), None);
    }

    #[test]
    fn ranges_and_summaries() {
        let mut history = LoadHistory::new(100);
        for i in 0..10 {
            let peak = if i == 6 { 0.9 } else { 0.3 };
            history.push_point(point(100.0 + i as f64, 0.1 * (i % 2 + 1) as f32, peak));
        }
        history.mark_at(102.5, MarkerKind::Snapshot, "Verse".into());
        history.mark_at(106.0, MarkerKind::Dropout, "1 dropout".into());
        history.mark_at(108.0, MarkerKind::Dropout, "2 dropouts".into());

        let times: Vec<f64> = history.range(102.0, 105.0).map(|p| p.time).collect();
        assert_eq!(times, vec![102.0, 103.0, 104.0, 105.0]);
        assert_eq!(history.range(0.0, 50.0).count(), 0);
        assert_eq!(history.range(105.0, 101.0).count(), 0, "inverted range");
        assert_eq!(history.range(0.0, 1e12).count(), 10);

        let summary = history.summary(104.0, 107.0).unwrap();
        assert!((summary.peak - 0.9).abs() < 1e-6);
        assert_eq!(summary.peak_time, 106.0);
        assert!((summary.average - 0.15).abs() < 1e-6);
        assert_eq!(summary.dropouts, 1);
        assert_eq!(history.summary(0.0, 1e12).unwrap().dropouts, 2);
        assert_eq!(history.summary(0.0, 50.0), None);

        let labels: Vec<&str> = history
            .markers_in(100.0, 107.0)
            .map(|m| m.label.as_str())
            .collect();
        assert_eq!(labels, vec!["Verse", "1 dropout"]);
    }
}
