use crate::{ApiTranslator, GraphicsBackend, RuntimeCapabilities};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

/// User-facing, versioned graphics choices. Exact component revisions stay in
/// the runtime manifest; this catalogue only names complete supported paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsCatalogue {
    pub schema_version: u32,
    pub default_stack: String,
    #[serde(default)]
    pub options: BTreeMap<String, GraphicsOption>,
    pub stacks: Vec<GraphicsStack>,
}

impl GraphicsCatalogue {
    /// Parse and validate a graphics catalogue encoded as TOML.
    ///
    /// # Errors
    ///
    /// Returns an error when the document is invalid TOML or contains an
    /// ambiguous, unknown, or inert user-facing choice.
    pub fn from_toml(source: &str) -> Result<Self, CatalogueError> {
        let catalogue: Self = toml::from_str(source)?;
        catalogue.validate()?;
        Ok(catalogue)
    }

    /// Validate cross-reference and user-choice invariants.
    ///
    /// # Errors
    ///
    /// Returns the first invalid catalogue invariant.
    pub fn validate(&self) -> Result<(), CatalogueError> {
        if self.schema_version != 1 {
            return Err(CatalogueError::UnsupportedSchema(self.schema_version));
        }
        if self.stacks.is_empty() {
            return Err(CatalogueError::NoStacks);
        }
        let mut ids = std::collections::BTreeSet::new();
        for stack in &self.stacks {
            if stack.id.trim().is_empty()
                || stack.label.trim().is_empty()
                || stack.description.trim().is_empty()
            {
                return Err(CatalogueError::InvalidStack(stack.id.clone()));
            }
            if !ids.insert(stack.id.as_str()) {
                return Err(CatalogueError::DuplicateStack(stack.id.clone()));
            }
            let mut option_ids = std::collections::BTreeSet::new();
            for option in &stack.options {
                if !self.options.contains_key(option) {
                    return Err(CatalogueError::UnknownStackOption {
                        stack: stack.id.clone(),
                        option: option.clone(),
                    });
                }
                if !option_ids.insert(option.as_str()) {
                    return Err(CatalogueError::DuplicateStackOption {
                        stack: stack.id.clone(),
                        option: option.clone(),
                    });
                }
            }
        }
        if !ids.contains(self.default_stack.as_str()) {
            return Err(CatalogueError::UnknownDefault(self.default_stack.clone()));
        }
        for (id, option) in &self.options {
            if id.trim().is_empty()
                || option.label().trim().is_empty()
                || option.description().trim().is_empty()
            {
                return Err(CatalogueError::InvalidOption(id.clone()));
            }
            if let GraphicsOption::Integer {
                values, default, ..
            } = option
                && (values.is_empty() || !values.contains(default))
            {
                return Err(CatalogueError::InvalidOption(id.clone()));
            }
        }
        Ok(())
    }

    /// Report every catalogue stack as selectable or rejected for a probed
    /// runtime. The caller must never replace a rejected requested stack with
    /// another entry silently.
    #[must_use]
    pub fn availability(&self, capabilities: &RuntimeCapabilities) -> GraphicsCatalogueReport {
        let stacks =
            self.stacks
                .iter()
                .map(|stack| {
                    let mut reasons = Vec::new();
                    match capabilities.backends.get(&stack.backend) {
                        None => reasons
                            .push("backend was not reported by the capability probe".to_owned()),
                        Some(backend) if !backend.available => {
                            reasons.push("backend is installed but unavailable".to_owned());
                        }
                        Some(backend) if !backend.translators.contains(&stack.translator) => {
                            reasons.push(format!(
                                "backend does not report API translator {}",
                                stack.translator
                            ));
                        }
                        Some(_) => {}
                    }
                    GraphicsStackAvailability {
                        id: stack.id.clone(),
                        selectable: reasons.is_empty(),
                        reasons: if reasons.is_empty() {
                            vec!["all declared requirements are available".to_owned()]
                        } else {
                            reasons
                        },
                    }
                })
                .collect();
        GraphicsCatalogueReport {
            default_stack: self.default_stack.clone(),
            stacks,
        }
    }
}

/// An option which can be rendered directly by Settings. Options are narrowly
/// typed so a UI cannot turn them into raw environment-variable text fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum GraphicsOption {
    Integer {
        label: String,
        description: String,
        values: Vec<u32>,
        default: u32,
        #[serde(default = "restart_required")]
        restart_required: bool,
    },
    Boolean {
        label: String,
        description: String,
        default: bool,
        #[serde(default = "restart_required")]
        restart_required: bool,
    },
}

impl GraphicsOption {
    fn label(&self) -> &str {
        match self {
            Self::Integer { label, .. } | Self::Boolean { label, .. } => label,
        }
    }

    fn description(&self) -> &str {
        match self {
            Self::Integer { description, .. } | Self::Boolean { description, .. } => description,
        }
    }
}

const fn restart_required() -> bool {
    true
}

/// One complete translator/transport/host-driver choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsStack {
    pub id: String,
    pub label: String,
    pub description: String,
    pub status: GraphicsStackStatus,
    pub backend: GraphicsBackend,
    pub translator: ApiTranslator,
    pub translator_label: String,
    pub transport: String,
    pub transport_label: String,
    pub host_target: String,
    pub host_driver: String,
    pub graphics_profile: String,
    pub host_vulkan_lane: String,
    #[serde(default)]
    pub options: Vec<String>,
}

/// The qualification label displayed next to a user-selectable stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GraphicsStackStatus {
    Stable,
    Experimental,
    Diagnostic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphicsCatalogueReport {
    pub default_stack: String,
    pub stacks: Vec<GraphicsStackAvailability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphicsStackAvailability {
    pub id: String,
    pub selectable: bool,
    pub reasons: Vec<String>,
}

#[derive(Debug, Error)]
pub enum CatalogueError {
    #[error("invalid graphics catalogue TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("graphics catalogue schema {0} is unsupported; expected 1")]
    UnsupportedSchema(u32),
    #[error("graphics catalogue must contain at least one stack")]
    NoStacks,
    #[error("graphics stack {0:?} must have a non-empty id, label, and description")]
    InvalidStack(String),
    #[error("graphics stack {0:?} appears more than once")]
    DuplicateStack(String),
    #[error("default stack {0:?} is not in the catalogue")]
    UnknownDefault(String),
    #[error("stack {stack:?} references unknown option {option:?}")]
    UnknownStackOption { stack: String, option: String },
    #[error("stack {stack:?} lists option {option:?} more than once")]
    DuplicateStackOption { stack: String, option: String },
    #[error("graphics option {0:?} is incomplete or has an invalid default")]
    InvalidOption(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BackendCapabilities;
    use std::collections::BTreeMap;

    const CATALOGUE: &str = include_str!("../../../config/graphics-catalogue.toml");

    #[test]
    fn parses_the_shared_user_facing_catalogue() {
        let catalogue = GraphicsCatalogue::from_toml(CATALOGUE).unwrap();
        assert_eq!(catalogue.default_stack, "dxvk-moltenvk");
        assert_eq!(catalogue.stacks.len(), 6);
        assert!(
            catalogue
                .stacks
                .iter()
                .any(|stack| stack.id == "wined3d-llvmpipe")
        );
        assert!(
            catalogue
                .stacks
                .iter()
                .any(|stack| stack.id == "dxvk-lavapipe")
        );
        assert!(matches!(
            catalogue.options["drawable-count"],
            GraphicsOption::Integer { default: 3, .. }
        ));
    }

    #[test]
    fn reports_rejected_stack_without_substitution() {
        let catalogue = GraphicsCatalogue::from_toml(CATALOGUE).unwrap();
        let capabilities = RuntimeCapabilities {
            schema_version: 1,
            runtime_bundle: Some("test".to_owned()),
            guest: None,
            backends: BTreeMap::from([(
                GraphicsBackend::VenusMoltenVk,
                BackendCapabilities {
                    available: true,
                    implementation_version: None,
                    translators: vec![ApiTranslator::Dxvk],
                    vulkan: None,
                    features: Vec::new(),
                    diagnostics: Vec::new(),
                },
            )]),
        };
        let report = catalogue.availability(&capabilities);
        assert!(report.stacks[0].selectable);
        assert!(!report.stacks[2].selectable);
        assert_eq!(
            report.stacks[2].reasons,
            ["backend was not reported by the capability probe"]
        );
    }
}
