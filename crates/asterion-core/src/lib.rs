//! Stable data and policy for the Asterion runtime.
//!
//! This crate intentionally has no VM, renderer, Steam, or macOS UI dependency.
//! It is the contract between probes, per-game profiles, launchers, and reports.

mod capabilities;
mod measurement;
mod profile;
mod selection;

pub use capabilities::{
    BackendCapabilities, RuntimeCapabilities, VulkanCapabilities, VulkanVersion,
};
pub use measurement::{CacheState, MeasurementError, MeasurementRun, MeasurementSummary};
pub use profile::{
    BackendCandidate, BackendRequirements, CandidateStatus, GameIdentity, GameProfile,
    GraphicsBackend, LaunchConfiguration, ProfileError, RuntimeConfiguration, ValidationPlan,
};
pub use selection::{CandidateDecision, SelectionReport, select_backend};
