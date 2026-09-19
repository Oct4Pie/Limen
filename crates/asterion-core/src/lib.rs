//! Stable data and policy for the Asterion runtime.
//!
//! This crate intentionally has no VM, renderer, Steam, or macOS UI dependency.
//! It is the contract between probes, per-game profiles, launchers, and reports.

mod capabilities;
mod manifest;
mod measurement;
mod profile;
mod selection;

pub use capabilities::{
    BackendCapabilities, FexCapabilities, GuestCapabilities, RuntimeCapabilities,
    VulkanCapabilities, VulkanVersion,
};
pub use manifest::{
    BackendInstall, ManifestError, RuntimeArtifact, RuntimeComponent, RuntimeManifest,
};
pub use measurement::{
    CacheState, MeasurementError, MeasurementRun, MeasurementSummary, ResourceSample, RunFailure,
};
pub use profile::{
    BackendCandidate, BackendRequirements, CandidateStatus, GameIdentity, GameProfile,
    GraphicsBackend, LaunchConfiguration, ProfileError, RuntimeConfiguration, ValidationPlan,
};
pub use selection::{CandidateDecision, SelectionReport, select_backend};
