use crate::VulkanVersion;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GraphicsBackend {
    NeptuneDxmt,
    VenusMoltenVk,
}

impl std::fmt::Display for GraphicsBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NeptuneDxmt => formatter.write_str("neptune-dxmt"),
            Self::VenusMoltenVk => formatter.write_str("venus-molten-vk"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameProfile {
    pub schema_version: u32,
    pub id: String,
    pub game: GameIdentity,
    pub runtime: RuntimeConfiguration,
    pub graphics: Vec<BackendCandidate>,
    #[serde(default)]
    pub launch: LaunchConfiguration,
    pub validation: ValidationPlan,
}

impl GameProfile {
    /// Parses and validates a game profile encoded as TOML.
    ///
    /// # Errors
    ///
    /// Returns an error when the input is invalid TOML or violates a profile
    /// invariant.
    pub fn from_toml(source: &str) -> Result<Self, ProfileError> {
        let profile: Self = toml::from_str(source)?;
        profile.validate()?;
        Ok(profile)
    }

    /// Checks invariants that serde cannot express in the data shape.
    ///
    /// # Errors
    ///
    /// Returns the first profile invariant that is not satisfied.
    pub fn validate(&self) -> Result<(), ProfileError> {
        if self.schema_version != 1 {
            return Err(ProfileError::UnsupportedSchema(self.schema_version));
        }
        if self.id.trim().is_empty() {
            return Err(ProfileError::EmptyId);
        }
        if self.graphics.is_empty() {
            return Err(ProfileError::NoGraphicsCandidates);
        }

        let mut seen = BTreeSet::new();
        for candidate in &self.graphics {
            if !seen.insert(candidate.backend) {
                return Err(ProfileError::DuplicateBackend(candidate.backend));
            }
        }
        if self.validation.scenario.trim().is_empty() {
            return Err(ProfileError::EmptyValidationScenario);
        }
        if self.validation.duration_seconds == 0 {
            return Err(ProfileError::ZeroValidationDuration);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameIdentity {
    pub name: String,
    pub store: String,
    #[serde(default)]
    pub app_id: Option<String>,
    pub executable: String,
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeConfiguration {
    pub bundle: String,
    pub proton: String,
    pub fex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendCandidate {
    pub backend: GraphicsBackend,
    pub status: CandidateStatus,
    #[serde(default)]
    pub requirements: BackendRequirements,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CandidateStatus {
    Supported,
    Testing,
    Experimental,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendRequirements {
    #[serde(default)]
    pub minimum_vulkan_api: Option<VulkanVersion>,
    #[serde(default)]
    pub vulkan_features: Vec<String>,
    #[serde(default)]
    pub vulkan_extensions: Vec<String>,
    #[serde(default)]
    pub backend_features: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchConfiguration {
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub arguments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationPlan {
    pub scenario: String,
    pub duration_seconds: u32,
    pub resolution: String,
    pub settings: String,
}

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("invalid profile TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("profile schema {0} is unsupported; expected 1")]
    UnsupportedSchema(u32),
    #[error("profile id cannot be empty")]
    EmptyId,
    #[error("profile must contain at least one graphics candidate")]
    NoGraphicsCandidates,
    #[error("graphics backend {0} appears more than once")]
    DuplicateBackend(GraphicsBackend),
    #[error("validation scenario cannot be empty")]
    EmptyValidationScenario,
    #[error("validation duration must be greater than zero")]
    ZeroValidationDuration,
}
