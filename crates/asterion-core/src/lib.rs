//! Stable data and policy for the Asterion runtime.
//!
//! This crate intentionally has no VM, renderer, Steam, or macOS UI dependency.
//! It is the contract between probes, per-game profiles, launchers, and reports.

mod app_state;
mod capabilities;
mod catalogue;
mod manifest;
mod manifest_signature;
mod measurement;
mod preferences;
mod profile;
mod selection;
mod steam_library;

pub use app_state::{
    FailureStage, LifecycleError, VmLifecycle, VmLifecycleEvent, VmLifecycleState,
};
pub use capabilities::{
    BackendCapabilities, FexCapabilities, GuestCapabilities, RuntimeCapabilities,
    VulkanCapabilities, VulkanVersion,
};
pub use catalogue::{
    CatalogueError, GraphicsCatalogue, GraphicsCatalogueReport, GraphicsOption, GraphicsStack,
    GraphicsStackAvailability, GraphicsStackStatus,
};
pub use manifest::{
    BackendInstall, ManifestError, RuntimeArtifact, RuntimeComponent, RuntimeManifest, RuntimePatch,
};
pub use manifest_signature::{
    ManifestSignatureError, RuntimeManifestSignature, SIGNATURE_SCHEMA_VERSION,
    decode_manifest_public_key, encode_manifest_public_key,
};
pub use measurement::{
    CacheState, MeasurementError, MeasurementRun, MeasurementSummary, ResourceSample, RunFailure,
};
pub use preferences::{
    AppPreferences, DisplayPointSize, DisplayPreferences, FexCachePolicy, GraphicsOptionValue,
    GraphicsPreferences, PreferencesError, PreferencesStore, ResizePolicy,
    ResolvedGraphicsPreferences, RetinaScale, SelectionObjective, TitleGraphicsOverrides,
    TitlePreferences, VmPreferences, resolve_graphics_preferences,
};
pub use profile::{
    ApiTranslator, BackendCandidate, BackendRequirements, CandidateStatus, GameIdentity,
    GameProfile, GraphicsBackend, LaunchConfiguration, ProfileError, RuntimeConfiguration,
    ValidationPlan,
};
pub use selection::{CandidateDecision, SelectionReport, select_backend};
pub use steam_library::{
    STEAM_LIBRARY_REPORT_SCHEMA_VERSION, SteamClientEvidence, SteamInstalledTitle,
    SteamLibraryReport,
};
