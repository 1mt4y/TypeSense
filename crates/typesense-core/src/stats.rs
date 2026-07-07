//! Lightweight runtime statistics: keystroke/correction counts and a rolling
//! window of correction latencies, surfaced in the settings UI.

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Rolling statistics. Cheap to update on the hot path (a push + counter bump).
#[derive(Debug, Clone)]
pub struct Stats {
    keystrokes: u64,
    corrections: u64,
    rejections: u64,
    ai_consultations: u64,
    latencies_us: VecDeque<u32>,
    cap: usize,
}

impl Default for Stats {
    fn default() -> Self {
        Stats {
            keystrokes: 0,
            corrections: 0,
            rejections: 0,
            ai_consultations: 0,
            latencies_us: VecDeque::with_capacity(256),
            cap: 256,
        }
    }
}

impl Stats {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_keystroke(&mut self) {
        self.keystrokes += 1;
    }

    pub fn record_correction(&mut self, latency: Duration) {
        self.corrections += 1;
        let us = latency.as_micros().min(u32::MAX as u128) as u32;
        if self.latencies_us.len() == self.cap {
            self.latencies_us.pop_front();
        }
        self.latencies_us.push_back(us);
    }

    pub fn record_rejection(&mut self) {
        self.rejections += 1;
    }

    pub fn record_ai(&mut self) {
        self.ai_consultations += 1;
    }

    /// A serializable snapshot for the UI.
    pub fn snapshot(&self) -> StatsSnapshot {
        let mut sorted: Vec<u32> = self.latencies_us.iter().copied().collect();
        sorted.sort_unstable();
        StatsSnapshot {
            keystrokes: self.keystrokes,
            corrections: self.corrections,
            rejections: self.rejections,
            ai_consultations: self.ai_consultations,
            avg_us: mean(&sorted),
            p50_us: percentile(&sorted, 0.50),
            p95_us: percentile(&sorted, 0.95),
            samples: sorted.len(),
        }
    }
}

/// A point-in-time view of [`Stats`], safe to send to the UI thread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsSnapshot {
    pub keystrokes: u64,
    pub corrections: u64,
    pub rejections: u64,
    pub ai_consultations: u64,
    pub avg_us: u32,
    pub p50_us: u32,
    pub p95_us: u32,
    pub samples: usize,
}

fn mean(sorted: &[u32]) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    (sorted.iter().map(|&x| x as u64).sum::<u64>() / sorted.len() as u64) as u32
}

fn percentile(sorted: &[u32], p: f64) -> u32 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_counts_and_percentiles() {
        let mut s = Stats::new();
        for _ in 0..10 {
            s.record_keystroke();
        }
        for us in [10u64, 20, 30, 40, 100] {
            s.record_correction(Duration::from_micros(us));
        }
        let snap = s.snapshot();
        assert_eq!(snap.keystrokes, 10);
        assert_eq!(snap.corrections, 5);
        assert_eq!(snap.p50_us, 30);
        assert!(snap.p95_us >= 40);
        assert!(snap.avg_us > 0);
    }

    #[test]
    fn latency_window_is_bounded() {
        let mut s = Stats::new();
        for i in 0..1000 {
            s.record_correction(Duration::from_micros(i));
        }
        assert!(s.latencies_us.len() <= s.cap);
    }
}
