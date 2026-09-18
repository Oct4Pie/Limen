use crate::GraphicsBackend;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CacheState {
    Cold,
    Warm,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementRun {
    pub schema_version: u32,
    pub run_id: String,
    pub profile_id: String,
    pub runtime_bundle: String,
    pub backend: GraphicsBackend,
    pub cache_state: CacheState,
    pub frame_times_ms: Vec<f64>,
    #[serde(default)]
    pub dropped_frames: u64,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MeasurementSummary {
    pub run_id: String,
    pub sample_count: usize,
    pub duration_seconds: f64,
    pub average_fps: f64,
    pub one_percent_low_fps: f64,
    pub p50_frame_ms: f64,
    pub p95_frame_ms: f64,
    pub p99_frame_ms: f64,
    pub long_frames_over_50_ms: usize,
    pub dropped_frames: u64,
}

#[derive(Debug, Error, PartialEq)]
pub enum MeasurementError {
    #[error("measurement schema {0} is unsupported; expected 1")]
    UnsupportedSchema(u32),
    #[error("measurement contains no frame times")]
    NoFrames,
    #[error("measurement contains more than {0} frame times")]
    TooManyFrames(u32),
    #[error("frame time at index {index} must be finite and greater than zero; observed {value}")]
    InvalidFrameTime { index: usize, value: f64 },
}

impl MeasurementRun {
    /// Validates and summarizes the raw frame-time samples in this run.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsupported schema, an empty or impractically
    /// large capture, or a frame time that is non-finite or not positive.
    pub fn summarize(&self) -> Result<MeasurementSummary, MeasurementError> {
        if self.schema_version != 1 {
            return Err(MeasurementError::UnsupportedSchema(self.schema_version));
        }
        if self.frame_times_ms.is_empty() {
            return Err(MeasurementError::NoFrames);
        }
        let sample_count = u32::try_from(self.frame_times_ms.len())
            .map_err(|_| MeasurementError::TooManyFrames(u32::MAX))?;
        for (index, value) in self.frame_times_ms.iter().copied().enumerate() {
            if !value.is_finite() || value <= 0.0 {
                return Err(MeasurementError::InvalidFrameTime { index, value });
            }
        }

        let mut sorted = self.frame_times_ms.clone();
        sorted.sort_by(f64::total_cmp);
        let total_ms = sorted.iter().sum::<f64>();
        let mean_ms = total_ms / f64::from(sample_count);
        let slow_count = sorted.len().div_ceil(100);
        let slow_count_u32 =
            u32::try_from(slow_count).map_err(|_| MeasurementError::TooManyFrames(u32::MAX))?;
        let slow_mean_ms =
            sorted.iter().rev().take(slow_count).sum::<f64>() / f64::from(slow_count_u32);

        Ok(MeasurementSummary {
            run_id: self.run_id.clone(),
            sample_count: sorted.len(),
            duration_seconds: total_ms / 1_000.0,
            average_fps: 1_000.0 / mean_ms,
            one_percent_low_fps: 1_000.0 / slow_mean_ms,
            p50_frame_ms: percentile(&sorted, 50),
            p95_frame_ms: percentile(&sorted, 95),
            p99_frame_ms: percentile(&sorted, 99),
            long_frames_over_50_ms: sorted.iter().filter(|value| **value > 50.0).count(),
            dropped_frames: self.dropped_frames,
        })
    }
}

fn percentile(sorted: &[f64], percentage: usize) -> f64 {
    let rank =
        (sorted.len() / 100) * percentage + ((sorted.len() % 100) * percentage).div_ceil(100);
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_known_frame_times() {
        let mut frames = vec![10.0; 99];
        frames.push(100.0);
        let run = MeasurementRun {
            schema_version: 1,
            run_id: "run-1".to_owned(),
            profile_id: "game".to_owned(),
            runtime_bundle: "bundle".to_owned(),
            backend: GraphicsBackend::NeptuneDxmt,
            cache_state: CacheState::Warm,
            frame_times_ms: frames,
            dropped_frames: 2,
            notes: Vec::new(),
        };

        let summary = run.summarize().unwrap();
        assert!((summary.average_fps - 91.743).abs() < 0.001);
        assert!((summary.one_percent_low_fps - 10.0).abs() < f64::EPSILON);
        assert!((summary.p99_frame_ms - 10.0).abs() < f64::EPSILON);
        assert_eq!(summary.long_frames_over_50_ms, 1);
    }
}
