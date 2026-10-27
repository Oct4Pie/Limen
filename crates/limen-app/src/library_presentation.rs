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
                    let label = if title.installation_state
                        == limen_core::AppInstallationState::NeedsSetup
                    {
                        format!("{} — Needs setup", title.display_name)
                    } else if title.graphics.is_err() {
                        format!("{} — needs reset", title.display_name)
                    } else {
                        title.display_name.clone()
                    };
                    (title.title_id.clone(), label)
                })
                .collect(),
            selected_title_id: title.map(|title| title.title_id.clone()),
            stacks: title.map_or_else(Vec::new, |title| {
                if title.installation_state == limen_core::AppInstallationState::NeedsSetup {
                    Vec::new()
                } else if title.graphics.is_err() {
                    vec![crate::library_model::LibraryStackChoice {
                        id: None,
                        label: "Saved settings can’t be read".into(),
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
                summary: "Start Limen to see your apps, then choose Refresh Library.".to_owned(),
                graphics_stacks: Vec::new(),
                titles: Vec::new(),
            },
            LibrarySnapshot::Reported(report) => Self {
                summary: library_summary(
                    &report.client,
                    report
                        .titles
                        .iter()
                        .filter(|title| {
                            title.installation_state == limen_core::AppInstallationState::Installed
                        })
                        .count(),
                    report
                        .titles
                        .iter()
                        .filter(|t| t.title_id.starts_with("exe-"))
                        .count(),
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
    app_count: usize,
    installed_bytes: u64,
) -> String {
    if app_count > 0 {
        let apps = if title_count == 1 {
            "1 app".into()
        } else {
            format!("{title_count} apps")
        };
        return apps;
    }
    match client {
        SteamClientEvidence::NotInstalled => "Steam isn’t installed.".to_owned(),
        SteamClientEvidence::Staged => {
            "Steam is ready. Open Steam on the desktop and sign in to finish setting it up."
                .to_owned()
        }
        SteamClientEvidence::Installed {
            recorded_account_count,
        } => {
            let games = match title_count {
                0 => "No apps installed".to_owned(),
                1 => "1 app installed".to_owned(),
                count => format!("{count} apps installed"),
            };
            let account = if *recorded_account_count == 0 {
                " · Not signed in to Steam"
            } else {
                ""
            };
            format!("{games} · {}{account}", byte_count_label(installed_bytes))
        }
    }
}

fn graphics_stack_line(stack: &LibraryGraphicsStack) -> String {
    let state = if stack.selectable {
        "Available"
    } else {
        "Unavailable"
    };
    let status = match stack.status {
        limen_core::GraphicsStackStatus::Stable => "",
        limen_core::GraphicsStackStatus::Experimental => " (experimental)",
        limen_core::GraphicsStackStatus::Diagnostic => " (troubleshooting only)",
    };
    let reason = if stack.reasons.is_empty() {
        String::new()
    } else {
        format!(" — {}", stack.reasons.join("; "))
    };
    format!("{}{status}: {state}{reason}", stack.label)
}

fn title_line(title: &LibraryTitle) -> String {
    if title.installation_state != limen_core::AppInstallationState::Installed {
        return format!(
            "{} · {}",
            title.display_name,
            title.installation_state.label()
        );
    }
    if let Err(error) = &title.graphics {
        return format!(
            "{} · {} · {}. Choose Use App Default to reset this app.",
            title.display_name,
            byte_count_label(title.installed_bytes),
            error
                .lines()
                .next()
                .unwrap_or("Its graphics settings can’t be read"),
        );
    }
    let policy = title.requested_stack.as_ref().map_or_else(
        || "Uses your default graphics settings".to_owned(),
        |stack| format!("Uses {stack} for this app where supported"),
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
    if title.installation_state == limen_core::AppInstallationState::NeedsSetup {
        return format!(
            "{} · Needs setup\nSource: {}\n\nChoose this app’s executable to finish setup.",
            title.display_name,
            title.sources.join(", ")
        );
    }
    if let Err(error) = &title.graphics {
        return format!("{error}\nChoose Use App Default to reset this app.");
    }
    let mut lines = vec![
        title_line(title),
        format!("Source: {}", title.sources.join(", ")),
        String::new(),
        "Graphics used at next launch:".into(),
    ];
    lines.extend(title.api_routes.iter().map(|route| {
        format!(
            "{}: {} ({})",
            route.api,
            route.stack.as_deref().unwrap_or("Not available"),
            if route.title_override {
                "this app"
            } else {
                "default"
            },
        )
    }));
    lines.push("\nChanges apply the next time the app starts.".into());
    lines.join("\n")
}

fn byte_count_label(bytes: u64) -> String {
    crate::storage_capacity::human_bytes(bytes)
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
            "Start Limen to see your apps, then choose Refresh Library."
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
                installation_state: limen_core::AppInstallationState::Installed,
                sources: vec!["Steam".into()],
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
        assert!(presentation.titles[0].contains("for this app"));
    }
}
