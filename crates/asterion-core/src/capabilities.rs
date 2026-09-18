use crate::GraphicsBackend;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{collections::BTreeMap, fmt, str::FromStr};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeCapabilities {
    pub schema_version: u32,
    #[serde(default)]
    pub runtime_bundle: Option<String>,
    #[serde(default)]
    pub guest: Option<GuestCapabilities>,
    #[serde(default)]
    pub backends: BTreeMap<GraphicsBackend, BackendCapabilities>,
}

impl RuntimeCapabilities {
    /// Parses a capability probe encoded as TOML.
    ///
    /// # Errors
    ///
    /// Returns an error when the input is not valid TOML or does not match the
    /// capability schema.
    pub fn from_toml(source: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(source)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendCapabilities {
    pub available: bool,
    #[serde(default)]
    pub implementation_version: Option<String>,
    #[serde(default)]
    pub vulkan: Option<VulkanCapabilities>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestCapabilities {
    pub architecture: String,
    pub kernel_release: String,
    pub ntsync_available: bool,
    #[serde(default)]
    pub fex: Option<FexCapabilities>,
    #[serde(default)]
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FexCapabilities {
    pub version: String,
    #[serde(default)]
    pub gpr_tso_strategy: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VulkanCapabilities {
    pub api_version: VulkanVersion,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub device_type: Option<String>,
    #[serde(default)]
    pub driver_name: Option<String>,
    #[serde(default)]
    pub driver_info: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct VulkanVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl VulkanVersion {
    #[must_use]
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for VulkanVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VulkanVersionError {
    #[error("expected a Vulkan version like 1.3 or 1.3.280")]
    InvalidShape,
    #[error("Vulkan version components must be unsigned 16-bit integers")]
    InvalidNumber,
}

impl FromStr for VulkanVersion {
    type Err = VulkanVersionError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let components = value.split('.').collect::<Vec<_>>();
        if !(2..=3).contains(&components.len()) {
            return Err(VulkanVersionError::InvalidShape);
        }

        let major = components[0]
            .parse()
            .map_err(|_| VulkanVersionError::InvalidNumber)?;
        let minor = components[1]
            .parse()
            .map_err(|_| VulkanVersionError::InvalidNumber)?;
        let patch = components
            .get(2)
            .map_or(Ok(0), |component| component.parse())
            .map_err(|_| VulkanVersionError::InvalidNumber)?;

        Ok(Self::new(major, minor, patch))
    }
}

impl Serialize for VulkanVersion {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for VulkanVersion {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_versions_compare_numerically() {
        let older: VulkanVersion = "1.3.280".parse().unwrap();
        let newer: VulkanVersion = "1.4".parse().unwrap();
        assert!(newer > older);
        assert_eq!(newer.to_string(), "1.4.0");
    }
}
