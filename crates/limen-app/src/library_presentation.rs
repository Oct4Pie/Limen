//! Presentation-ready Library text with no `AppKit` ownership.
//!
//! Keeping this mapping separate makes the native window a consumer of the
//! shared Library model, rather than a second source of graphics policy.

use crate::library_model::{LibraryGraphicsStack, LibrarySnapshot, LibraryTitle};
use limen_core::SteamClientEvidence;

/// IDs and labels actually displayed by the native popups. Callbacks use this
/// snapshot, never an index into a newer guest report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryMenus {
    pub titles: Vec<(String, String)>,
    pub selected_title_id: Option<String>,
    pub stacks: Vec<crate::library_model::LibraryStackChoice>,
}

impl LibraryMenus {
    #[must_use]
    pub fn from_snapshot(snapshot: &LibrarySnapshot, selected: Option<&str>) -> Self {
        let LibrarySnapshot::Reported(report) = snapshot else {
            return Self::default();
        };
        let title = selected
            .and_then(|id| report.titles.iter().find(|title| title.title_id == id))
            .or_else(|| report.titles.first());
        Self {
            titles: report
                .titles
                .iter()
                .map(|title| {
                    let label = if title.graphics.is_err() {
                        format!("{} — settings need reset", title.display_name)
                    } else {
                        title.display_name.clone()
                    };
                    (title.title_id.clone(), label)
                })
                .collect(),
            selected_title_id: title.map(|title| title.title_id.clone()),
            stacks: title.map_or_else(Vec::new, |title| {
                if title.graphics.is_err() {
                    vec![crate::library_model::LibraryStackChoice {
                        id: None,
                        label: "Saved settings are invalid".into(),
                        enabled: false,
                        selected: true,
                    }]
                } else {
                    report.stack_choices(title)
                }
            }),
        }
    }
}

/// The complete text needed by the small native Library window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryPresentation {
    pub summary: String,
    pub graphics_stacks: Vec<String>,
    pub titles: Vec<String>,
}

impl LibraryPresentation {
    /// Format a model snapshot without hiding unavailability or substituting a
    /// different graphics stack.
    #[must_use]
    pub fn from_snapshot(snapshot: &LibrarySnapshot) -> Self {
        match snapshot {
            LibrarySnapshot::NotReported => Self {
                summary: "Start Limen and wait for the guest's Steam library report, then choose Refresh Library. Play opens a selected title in the current desktop and starts the desktop if needed."
                    .to_owned(),
                graphics_stacks: Vec::new(),
                titles: Vec::new(),
            },
            LibrarySnapshot::Reported(report) => Self {
                summary: library_summary(
                    &report.client,
                    report.titles.len(),
                    report.installed_bytes,
                ),
                graphics_stacks: report
                    .graphics_stacks
                    .iter()
                    .map(graphics_stack_line)
                    .collect(),
                titles: report.titles.iter().map(title_line).collect(),
            },
        }
    }
}

fn library_summary(
    client: &SteamClientEvidence,
    title_count: usize,
    installed_bytes: u64,
) -> String {
    match client {
        SteamClientEvidence::NotInstalled => {
            "The guest did not find the native Steam client.".to_owned()
        }
        SteamClientEvidence::Staged => {
            "Native ARM64 Steam is staged. Open Steam in the desktop and sign in to initialize it."
                .to_owned()
        }
        SteamClientEvidence::Installed {
            recorded_account_count,
        } => format!(
            "{title_count} installed title(s), {} · {recorded_account_count} local account record(s).",
            byte_count_label(installed_bytes),
        ),
    }
}

fn graphics_stack_line(stack: &LibraryGraphicsStack) -> String {
    let state = if stack.selectable {
        "Selectable (capabilities only; gameplay not verified)"
    } else {
        "Unavailable"
    };
    let reason = if stack.reasons.is_empty() {
        String::new()
    } else {
        format!(" — {}", stack.reasons.join("; "))
    };
    format!("{state}: {} ({:?}){reason}", stack.label, stack.status)
}

fn title_line(title: &LibraryTitle) -> String {
    if let Err(error) = &title.graphics {
        return format!(
            "{} · {} · {}. Choose Use App Default to reset this title.",
            title.display_name,
            byte_count_label(title.installed_bytes),
            error
                .lines()
                .next()
                .unwrap_or("Invalid title graphics settings"),
        );
    }
    let policy = title.requested_stack.as_ref().map_or_else(
        || "Uses per-API app settings".to_owned(),
        |stack| format!("Saved title choice: {stack}; applies only to supported APIs"),
    );
    format!(
        "{} · {} · {policy}",
        title.display_name,
        byte_count_label(title.installed_bytes)
    )
}

/// Complete saved policy for the Library's selected-title details dialog.
#[must_use]
pub fn title_route_details(title: &LibraryTitle) -> String {
    if let Err(error) = &title.graphics {
        return format!("{error}\nUse App Default to reset only this title.");
    }
    let mut lines = vec![
        title_line(title),
        String::new(),
        "Saved routes for later launches:".into(),
    ];
    lines.extend(title.api_routes.iter().map(|route| {
        format!(
            "{}: {} ({})",
            route.api,
            route.stack.as_deref().unwrap_or("unavailable"),
            if route.title_override {
                "title choice"
            } else {
                "app settings"
            },
        )
    }));
    lines.push("\nThe running process route has not been observed here. Open games keep their route; selectable does not mean gameplay tested.".into());
    lines.join("\n")
}

fn byte_count_label(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    if bytes >= GIB {
        format!("{} GiB", one_decimal_unit(bytes, GIB))
    } else if bytes >= MIB {
        format!("{} MiB", one_decimal_unit(bytes, MIB))
    } else {
        format!("{bytes} bytes")
    }
}

fn one_decimal_unit(bytes: u64, unit: u64) -> String {
    let whole = bytes / unit;
    let tenth = bytes % unit * 10 / unit;
    format!("{whole}.{tenth}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_model::{LibraryGraphicsStack, LibraryReport, LibraryTitle};
    use limen_core::{
        GraphicsStackStatus, ResolvedGraphicsPreferences, SelectionObjective, SteamClientEvidence,
    };
    use std::collections::BTreeMap;

    #[test]
    fn reports_guest_readiness_instead_of_claiming_an_unreported_library_is_empty() {
        assert_eq!(
            LibraryPresentation::from_snapshot(&LibrarySnapshot::NotReported).summary,
            "Start Limen and wait for the guest's Steam library report, then choose Refresh Library. Play opens a selected title in the current desktop and starts the desktop if needed."
        );
    }

    #[test]
    fn preserves_unavailable_stack_reason_and_explicit_title_choice() {
        let snapshot = LibrarySnapshot::Reported(LibraryReport {
            client: SteamClientEvidence::Installed {
                recorded_account_count: 1,
            },
            installed_bytes: 2 * 1024 * 1024,
            graphics_stacks: vec![LibraryGraphicsStack {
                id: "dxvk-kosmickrisp".to_owned(),
                label: "DXVK / Venus / KosmicKrisp".to_owned(),
                status: GraphicsStackStatus::Experimental,
                selectable: false,
                reasons: vec!["KosmicKrisp feature missing".to_owned()],
            }],
            titles: vec![LibraryTitle {
                title_id: "steam-480".to_owned(),
                display_name: "Spacewar".to_owned(),
                installed_bytes: 100,
                graphics: Ok(ResolvedGraphicsPreferences {
                    stack: "neptune-dxmt".to_owned(),
                    objective: SelectionObjective::Compatibility,
                    option_values: BTreeMap::default(),
                }),
                uses_title_override: true,
                requested_stack: Some("neptune-dxmt".into()),
                api_routes: vec![],
            }],
        });

        let presentation = LibraryPresentation::from_snapshot(&snapshot);
        assert!(presentation.graphics_stacks[0].contains("Unavailable"));
        assert!(presentation.graphics_stacks[0].contains("KosmicKrisp feature missing"));
        assert!(presentation.titles[0].contains("neptune-dxmt"));
        assert!(presentation.titles[0].contains("title choice"));
    }
}
