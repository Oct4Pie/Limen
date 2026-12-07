//! Versioned, bounded control protocol between the macOS host and Linux guest.
//!
//! The transport is any ordered byte stream. The first implementation uses
//! stdio, and the VM implementation will attach the same stream to
//! virtio-console.

use limen_core::{GuestDisplayReport, RuntimeCapabilities, SteamLibraryReport};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use thiserror::Error;
mod gamepad;
pub use gamepad::{GamepadSnapshot, GamepadState, stick_axis, trigger_axis, valid_gamepads};

pub const PROTOCOL_VERSION: u16 = 2;
pub const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;

/// Session-scoped compositor handles, never caller-supplied process IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestWindow {
    pub id: String,
    pub title: String,
    pub app_id: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fullscreen: Option<bool>,
    pub can_terminate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum WindowRequest {
    /// Host ingress only: the VMM consumes this before compositor dispatch.
    SetGamepads {
        pads: GamepadSnapshot,
    },
    /// Renew a short compositor pacing lease. Zero restores normal pacing.
    SetBackgroundFrameRate {
        rate: BackgroundFrameRate,
    },
    List,
    Activate {
        id: String,
    },
    /// Send only when app window controls advertise correlated activation.
    AppWindowActivate {
        version: u16,
        id: String,
        request_id: u64,
    },
    /// Send only after a fresh report advertises this version of app window controls.
    AppWindowOperation {
        version: u16,
        id: String,
        operation: AppWindowOperation,
    },
    /// Send only when the report advertises `stream_version`.
    AppWindowStream {
        version: u16,
        id: String,
        stream_action: AppWindowStreamAction,
    },
    /// Move the window so its capture origin is at this guest layout point.
    AppWindowMove {
        version: u16,
        id: String,
        x: i32,
        y: i32,
    },
    /// Resize the window so its capture image is this many layout units.
    /// Send only when the report advertises `resize_supported`.
    AppWindowResize {
        version: u16,
        id: String,
        width: u32,
        height: u32,
    },
    /// Which windows the guest exports on its own. Send only when the
    /// report advertises `policy_supported`.
    AppWindowPolicy {
        version: u16,
        policy: AppWindowExportPolicy,
    },
    /// Click a guest tray item's menu entry, or activate the item when
    /// `menu` is `None`.
    TrayAction {
        version: u16,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        menu: Option<i32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        activate: bool,
    },
    /// Stop the guest's current window move where it is, without snapping.
    /// Send only when the report advertises `drag_supported`.
    AppWindowEndMove {
        version: u16,
    },
    /// Hide a window on the guest desktop while its Mac window shows it;
    /// it keeps its input. Send only when the report advertises
    /// `drag_supported`.
    AppWindowConceal {
        version: u16,
        id: String,
        hidden: bool,
    },
    /// Open files from shared folders in the app that owns the window.
    /// Guest paths under `/mnt/mac`; at most eight.
    AppWindowOpenFiles {
        version: u16,
        id: String,
        paths: Vec<String>,
    },
    /// Redraw the whole guest desktop once. Home skips desktop frames while
    /// it is hidden and asks for this when it shows the desktop again.
    DesktopRepaint {
        version: u16,
    },
    Close {
        id: String,
    },
    Terminate {
        id: String,
    },
    ShowDesktop,
    /// Refresh the bounded guest inventory without restarting the VM.
    RefreshLibrary,
    /// Send only after a fresh report advertises `steam_launch_supported`.
    LaunchSteam {
        app_id: u32,
        request_id: u64,
    },
    /// Resolve an inventory identity inside the guest, never a host command.
    /// Send only when the guest advertises `app_launch_supported`.
    LaunchApp {
        title_id: String,
        request_id: u64,
    },
    /// Open the guest's file chooser. Selecting a file adds it; it does not run.
    /// Send only when the guest advertises `app_add_supported`.
    AddApp {
        request_id: u64,
    },
    /// Link a reported unresolved install using a guest-owned file chooser.
    /// Never a path/command; requires `app_link_supported` from a fresh report.
    LinkApp {
        discovery_id: String,
        request_id: u64,
    },
    /// Send only when a fresh report contains `guest_controls`.
    ReadGuestControls,
    SetGuestControl {
        control: GuestControl,
        value: u8,
        request_id: u64,
    },
    /// Opt-in guest shell client; unavailable on the shipping compositor.
    Overview,
}

/// Version of the window-state operations. Surface export negotiates separately.
pub const APP_WINDOW_CONTROL_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppWindowOperation {
    Minimize,
    Unminimize,
    Maximize,
    Unmaximize,
}

/// Version of per-window frame streams; independent of the state operations.
pub const APP_WINDOW_STREAM_VERSION: u16 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestTray {
    pub items: Vec<TrayItem>,
    /// Recent guest notifications; Home shows each serial once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notifications: Vec<GuestNotification>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestNotification {
    pub serial: u64,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub desktop_entry: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayItem {
    /// Bus name and object path; stable while the item lives.
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub tooltip: String,
    /// `Active`, `Passive` (hidden) or `NeedsAttention`.
    #[serde(default)]
    pub status: String,
    /// Base64 PNG or SVG, sent in the first few reports after it changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub icon_id: String,
    #[serde(default)]
    pub menu: Vec<TrayMenuEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayMenuEntry {
    pub id: i32,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub separator: bool,
    /// Present for check and radio items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub radio: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TrayMenuEntry>,
}

/// `Always` exports every window (Always on Mac). `Requested` exports only
/// those Home asks for and returns the rest to the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppWindowExportPolicy {
    Requested,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppWindowStreamAction {
    Export,
    Unexport,
    /// Resend the last completed frame.
    Refresh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Capability flags on the wire.
pub struct AppWindowControls {
    pub version: u16,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activation_supported: bool,
    pub windows: Vec<AppWindowState>,
    /// Present only while the guest exporter runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub streams: Vec<AppWindowStream>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resize_supported: bool,
    /// Moves are reported and `AppWindowEndMove`/`AppWindowConceal` work.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drag_supported: bool,
    /// `AppWindowPolicy` works.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub policy_supported: bool,
    /// Name and icon of each app with an exported window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<AppWindowApp>,
}

/// A guest app as the Mac shows it. The icon comes in the app's first few
/// reports only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWindowApp {
    /// Same as `GuestWindow::app_id`.
    pub app_id: String,
    pub name: String,
    /// Base64 PNG or SVG, at most `MAX_APP_ICON_BYTES` decoded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

pub const MAX_APP_ICON_BYTES: usize = 256 * 1024;

/// One exported window. Frames name `stream`, `generation` and one of `resources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWindowStream {
    /// Same key as `GuestWindow::id`.
    pub id: String,
    pub stream: u32,
    pub generation: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// DRM fourcc.
    pub format: u32,
    /// virtio-gpu resource IDs of the capture buffers.
    pub resources: Vec<u32>,
    /// Guest layout position of pixel (0, 0).
    pub x: i32,
    pub y: i32,
    /// Window size in guest layout units; 0 when unknown. X11 clients draw
    /// at 1x, so it can differ from the buffer size.
    #[serde(default)]
    pub layout_width: u32,
    #[serde(default)]
    pub layout_height: u32,
    /// Window this one belongs to: a dialog's owner or a popup's window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// A menu, tooltip or list: no frame, never activated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub popup: bool,
}

impl AppWindowStream {
    /// XRGB8888/ARGB8888, linear, one plane, at most four buffers.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        const XR24: u32 = u32::from_le_bytes(*b"XR24");
        const AR24: u32 = u32::from_le_bytes(*b"AR24");
        self.stream != 0
            && (1..=8192).contains(&self.width)
            && (1..=8192).contains(&self.height)
            && u64::from(self.stride) >= u64::from(self.width) * 4
            && self.stride <= 8192 * 4 * 2
            && matches!(self.format, XR24 | AR24)
            && (1..=4).contains(&self.resources.len())
            && self.resources.iter().all(|resource| *resource != 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWindowActivation {
    pub request_id: u64,
    pub id: String,
    /// The compositor reported this exact window active after the request.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppWindowState {
    /// Same connection-scoped key as `GuestWindow::id`.
    pub id: String,
    pub minimized: bool,
    pub maximized: bool,
    /// Exact `ext-foreign-toplevel-list` identifier when the guest's capture lane provides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_id: Option<String>,
    /// Managed transient parent in the same window report, if one was published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// The player is dragging it on the guest desktop: where the
    /// pointer took hold, from the capture origin in layout units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving: Option<(i32, i32)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Independent optional services on the versioned wire.
pub struct WindowReport {
    /// Compositor fullscreen ownership, independent of focus. Unknown/failed
    /// observations must not authorize a host-driven guest modeset.
    #[serde(default)]
    pub display_mode_owned: Option<bool>,
    /// Set by the VMM only after negotiating the uinput bridge with the agent.
    #[serde(default)]
    pub gamepads_supported: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background_frame_rate_supported: bool,
    pub windows: Vec<GuestWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_window_controls: Option<AppWindowControls>,
    /// Guest tray icons (`StatusNotifierItem`s) for the Mac menu bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tray: Option<GuestTray>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_window_activation: Option<AppWindowActivation>,
    pub message: String,
    #[serde(default)]
    pub error: bool,
    /// Older agents drop these fields, keeping new actions off their wire.
    #[serde(default)]
    pub steam_launch_supported: bool,
    #[serde(default)]
    pub steam_launch_result: Option<SteamLaunchResult>,
    #[serde(default)]
    pub library_refresh_supported: bool,
    #[serde(default)]
    pub steam_library: Option<Box<SteamLibraryReport>>,
    #[serde(default)]
    pub app_launch_supported: bool,
    #[serde(default)]
    pub app_add_supported: bool,
    #[serde(default)]
    pub app_link_supported: bool,
    /// Omitted on routine polls; Some(empty) explicitly clears the catalogue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps: Option<Vec<LibraryApp>>,
    /// Separate from executable inventory so older hosts can ignore these rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_apps: Option<Vec<UnresolvedApp>>,
    #[serde(default)]
    pub app_result: Option<AppRequestResult>,
    #[serde(default)]
    pub guest_controls: Option<GuestControlsReport>,
}

impl WindowReport {
    /// Only a successful compositor observation can release display ownership.
    #[must_use]
    pub fn display_ownership(&self) -> Option<bool> {
        if self.error {
            None
        } else {
            self.display_mode_owned
        }
    }
}

/// Display pacing request. Limit the wire range before dispatching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct BackgroundFrameRate(u8);

impl TryFrom<u8> for BackgroundFrameRate {
    type Error = &'static str;

    fn try_from(hz: u8) -> Result<Self, Self::Error> {
        if hz <= 30 {
            Ok(Self(hz))
        } else {
            Err("background frame rate must be 0–30 Hz")
        }
    }
}

impl From<BackgroundFrameRate> for u8 {
    fn from(rate: BackgroundFrameRate) -> Self {
        rate.0
    }
}

impl BackgroundFrameRate {
    pub const NORMAL: Self = Self(0);
    pub const DEFAULT_HIDDEN: Self = Self(10);
}

#[cfg(test)]
mod background_frame_rate_tests {
    use super::{BackgroundFrameRate, WindowReport, WindowRequest};

    #[test]
    fn round_trip_and_validate_background_frame_rate() {
        for hz in [0, 1, 10, 30] {
            let request = WindowRequest::SetBackgroundFrameRate {
                rate: BackgroundFrameRate::try_from(hz).unwrap(),
            };
            let wire = format!(r#"{{"action":"set-background-frame-rate","rate":{hz}}}"#);
            assert_eq!(serde_json::to_string(&request).unwrap(), wire);
            assert_eq!(
                serde_json::from_str::<WindowRequest>(&wire).unwrap(),
                request
            );
        }
        for rate in ["31", "-1", "256", "10.5", "\"10\"", "null"] {
            let wire = format!(r#"{{"action":"set-background-frame-rate","rate":{rate}}}"#);
            assert!(serde_json::from_str::<WindowRequest>(&wire).is_err());
        }
        let old: WindowReport = serde_json::from_str(r#"{"windows":[],"message":""}"#).unwrap();
        assert!(!old.background_frame_rate_supported);
    }
}

#[cfg(test)]
mod display_ownership_tests {
    use super::WindowReport;

    #[test]
    fn old_and_failed_reports_cannot_claim_the_desktop_is_free() {
        let old: WindowReport = serde_json::from_str(r#"{"windows":[],"message":""}"#).unwrap();
        assert_eq!(old.display_ownership(), None);
        for owned in [None, Some(false), Some(true)] {
            let report = WindowReport {
                display_mode_owned: owned,
                ..Default::default()
            };
            let wire = serde_json::to_vec(&report).unwrap();
            assert_eq!(
                serde_json::from_slice::<WindowReport>(&wire).unwrap(),
                report
            );
            assert_eq!(report.display_ownership(), owned);
            assert_eq!(
                WindowReport {
                    error: true,
                    ..report
                }
                .display_ownership(),
                None
            );
        }
    }
}

/// A Steam URI handoff, not evidence that the game started or rendered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamLaunchResult {
    pub request_id: u64,
    pub app_id: u32,
    pub message: String,
    pub error: bool,
}

/// Windows-program inventory. Executable paths, prefix locations and launcher
/// arguments stay in the guest; the host can request only a reported identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryApp {
    pub title_id: String,
    pub display_name: String,
    pub installation_state: limen_core::AppInstallationState,
    pub sources: Vec<AppSource>,
}

/// A known install record with no identified executable; never launchable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnresolvedApp {
    pub discovery_id: String,
    pub display_name: String,
    pub sources: Vec<AppSource>,
}

impl UnresolvedApp {
    #[must_use]
    pub fn as_library_app(&self) -> LibraryApp {
        LibraryApp {
            title_id: self.discovery_id.clone(),
            display_name: self.display_name.clone(),
            installation_state: limen_core::AppInstallationState::NeedsSetup,
            sources: self.sources.clone(),
        }
    }
}

#[must_use]
pub fn valid_unresolved_app(app: &UnresolvedApp) -> bool {
    valid_discovery_app_id(&app.discovery_id) && valid_library_app(&app.as_library_app())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppSource {
    SteamShortcut,
    WindowsInstaller,
    StartMenu,
    Epic,
    Gog,
    Ea,
    BattleNet,
    Ubisoft,
    Itch,
    Portable,
    Added,
}

impl AppSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SteamShortcut => "Steam shortcut",
            Self::WindowsInstaller => "Windows installer",
            Self::StartMenu => "Start Menu",
            Self::Epic => "Epic Games",
            Self::Gog => "GOG Galaxy",
            Self::Ea => "EA app",
            Self::BattleNet => "Battle.net",
            Self::Ubisoft => "Ubisoft Connect",
            Self::Itch => "itch",
            Self::Portable => "Opened from the desktop",
            Self::Added => "Added by you",
        }
    }
}

/// A chooser/launch handoff result is not proof that a program rendered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppRequestResult {
    pub request_id: u64,
    pub title_id: Option<String>,
    pub message: String,
    pub error: bool,
}

#[must_use]
pub fn valid_library_app_id(id: &str) -> bool {
    id.strip_prefix("exe-").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// Discovery identities cannot be used as executable/settings identities.
#[must_use]
pub fn valid_discovery_app_id(id: &str) -> bool {
    id.strip_prefix("discovery-").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[must_use]
pub fn valid_library_app(app: &LibraryApp) -> bool {
    (valid_library_app_id(&app.title_id)
        || (valid_discovery_app_id(&app.title_id)
            && app.installation_state == limen_core::AppInstallationState::NeedsSetup))
        && !app.display_name.trim().is_empty()
        && app.display_name.len() <= 120
        && !app.display_name.chars().any(char::is_control)
        && !app.sources.is_empty()
        && app.sources.len() <= 16
}

/// Controls of the guest's services, never the host's output devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuestControl {
    Volume,
    Brightness,
}

impl GuestControl {
    #[must_use]
    pub const fn accepts(self, value: u8) -> bool {
        value <= 100 && (matches!(self, Self::Volume) || value >= 20)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestControlsReport {
    pub volume: Option<u8>,
    pub brightness: Option<u8>,
    /// Age at report time, so a fresh window heartbeat cannot freshen old values.
    pub sample_age_ms: Option<u64>,
    pub results: Vec<GuestControlResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestControlResult {
    pub request_id: u64,
    pub control: GuestControl,
    pub value: u8,
    pub message: String,
    pub error: bool,
}

const MAGIC: [u8; 4] = *b"ASTR";
const HEADER_BYTES: usize = 12;
const MAX_FRAME_BYTES: usize = HEADER_BYTES + MAX_PAYLOAD_BYTES;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "direction", content = "message", rename_all = "kebab-case")]
pub enum Message {
    Request(Request),
    Response(Response),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub command: RequestCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "kebab-case")]
pub enum RequestCommand {
    SetGamepads {
        pads: GamepadSnapshot,
    },
    WindowControl {
        request: WindowRequest,
    },
    Hello {
        host_version: String,
        minimum_protocol: u16,
        maximum_protocol: u16,
        /// Only return newer feature names when this host can decode them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        requested_features: Vec<AgentFeature>,
        /// Separate opt-in field: older agents ignore unknown Hello fields,
        /// but cannot decode a new enum value in `requested_features`.
        #[serde(default)]
        gamepad_forwarding: bool,
        /// Opt in to `ClipboardImage` and its commands.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipboard_images: bool,
    },
    GetCapabilities,
    GetSteamLibrary,
    GetClipboardText,
    GetDisplayReport,
    SetClipboardText {
        text: String,
    },
    /// One chunk of the guest clipboard image named by its SHA-256.
    GetClipboardImage {
        sha256: String,
        offset: u64,
    },
    /// One chunk of a Mac clipboard image; the last one publishes it.
    SetClipboardImage {
        sha256: String,
        total: u64,
        offset: u64,
        /// Base64, at most `CLIPBOARD_IMAGE_CHUNK_BYTES` decoded.
        data: String,
    },
    Shutdown,
    Ping {
        nonce: u64,
    },
}

/// Optional commands supported by a guest agent after the base protocol hello.
///
/// A host must not send an optional command unless the connected agent listed
/// it. This allows a newer VMM to keep booting an older bundled guest safely.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentFeature {
    Gamepads,
    WindowControl,
    WindowOverview,
    SteamLibrary,
    ClipboardText,
    DisplayReport,
    /// PNG clipboard images, in chunks. Only after `clipboard_images`.
    ClipboardImage,
}

/// Decoded bytes per clipboard image chunk; base64 keeps a frame under 1 MiB.
pub const CLIPBOARD_IMAGE_CHUNK_BYTES: usize = 384 * 1024;
/// Largest clipboard image either side sends.
pub const MAX_CLIPBOARD_IMAGE_BYTES: u64 = 16 << 20;

/// A PNG on the guest clipboard with no plain text offered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardImageInfo {
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub id: u64,
    pub body: ResponseBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum ResponseBody {
    Success { payload: ResponsePayload },
    Error { error: RemoteError },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "kebab-case")]
pub enum ResponsePayload {
    GamepadsSet,
    WindowControl {
        report: Box<WindowReport>,
    },
    Hello {
        agent_version: String,
        protocol_version: u16,
        #[serde(default)]
        features: Vec<AgentFeature>,
    },
    Capabilities {
        capabilities: Box<RuntimeCapabilities>,
    },
    SteamLibrary {
        library: Box<SteamLibraryReport>,
    },
    ClipboardText {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<ClipboardImageInfo>,
    },
    ClipboardTextSet,
    ClipboardImageChunk {
        /// Base64.
        data: String,
    },
    ClipboardImageSet {
        complete: bool,
    },
    DisplayReport {
        report: Option<Box<GuestDisplayReport>>,
    },
    ShutdownAccepted,
    Pong {
        nonce: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("transport I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid protocol frame magic")]
    InvalidMagic,
    #[error("protocol version {0} is unsupported; expected {PROTOCOL_VERSION}")]
    UnsupportedVersion(u16),
    #[error("protocol frame declares {declared} payload bytes; maximum is {maximum}")]
    Oversized { declared: usize, maximum: usize },
    #[error("protocol payload is invalid JSON: {0}")]
    InvalidPayload(#[from] serde_json::Error),
    #[error("protocol decoder buffered {buffered} bytes; maximum is {maximum}")]
    BufferLimit { buffered: usize, maximum: usize },
}

/// Incremental decoder for transports whose receive buffers do not preserve
/// protocol-frame boundaries.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buffered: Vec<u8>,
}

impl FrameDecoder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the next ordered fragment to the decoder.
    ///
    /// The bound is one complete maximum-sized frame. Callers should drain
    /// complete messages with [`Self::next_message`] between fragments.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::BufferLimit`] if the fragment would grow the
    /// undecoded buffer beyond one maximum-sized frame.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), ProtocolError> {
        let buffered =
            self.buffered
                .len()
                .checked_add(bytes.len())
                .ok_or(ProtocolError::BufferLimit {
                    buffered: usize::MAX,
                    maximum: MAX_FRAME_BYTES,
                })?;
        if buffered > MAX_FRAME_BYTES {
            return Err(ProtocolError::BufferLimit {
                buffered,
                maximum: MAX_FRAME_BYTES,
            });
        }
        self.buffered.extend_from_slice(bytes);
        Ok(())
    }

    /// Returns the next complete message, or `None` when another fragment is
    /// required. Malformed headers are rejected as soon as they are complete.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed headers, unsupported versions,
    /// oversized payloads, or invalid JSON.
    pub fn next_message(&mut self) -> Result<Option<Message>, ProtocolError> {
        if self.buffered.len() < HEADER_BYTES {
            return Ok(None);
        }
        validate_header(&self.buffered[..HEADER_BYTES])?;
        let declared = payload_length(&self.buffered[..HEADER_BYTES])?;
        let frame_bytes = HEADER_BYTES + declared;
        if self.buffered.len() < frame_bytes {
            return Ok(None);
        }
        let message = serde_json::from_slice(&self.buffered[HEADER_BYTES..frame_bytes])?;
        self.buffered.drain(..frame_bytes);
        Ok(Some(message))
    }

    #[must_use]
    pub fn buffered_bytes(&self) -> usize {
        self.buffered.len()
    }
}

/// Writes one complete message to an ordered byte stream.
///
/// # Errors
///
/// Returns an error when serialization fails, the payload exceeds the protocol
/// limit, or the transport cannot accept the complete frame.
pub fn write_message(writer: &mut impl Write, message: &Message) -> Result<(), ProtocolError> {
    let frame = encode_message(message)?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// Encodes one complete message for a transport that queues owned byte
/// buffers instead of implementing [`Write`].
///
/// # Errors
///
/// Returns an error when serialization fails or the payload exceeds the
/// protocol limit.
pub fn encode_message(message: &Message) -> Result<Vec<u8>, ProtocolError> {
    let payload = serde_json::to_vec(message)?;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(ProtocolError::Oversized {
            declared: payload.len(),
            maximum: MAX_PAYLOAD_BYTES,
        });
    }
    let payload_length = u32::try_from(payload.len()).map_err(|_| ProtocolError::Oversized {
        declared: payload.len(),
        maximum: MAX_PAYLOAD_BYTES,
    })?;

    let mut header = [0_u8; HEADER_BYTES];
    header[0..4].copy_from_slice(&MAGIC);
    header[4..6].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    header[6..8].copy_from_slice(&0_u16.to_be_bytes());
    header[8..12].copy_from_slice(&payload_length.to_be_bytes());
    let mut frame = Vec::with_capacity(HEADER_BYTES + payload.len());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Reads one complete message from an ordered byte stream.
///
/// Clean EOF before the next frame returns `Ok(None)`. EOF inside a frame is a
/// transport error.
///
/// # Errors
///
/// Returns an error for malformed headers, unsupported versions, oversized
/// payloads, invalid JSON, or transport failures.
pub fn read_message(reader: &mut impl Read) -> Result<Option<Message>, ProtocolError> {
    let mut header = [0_u8; HEADER_BYTES];
    match reader.read(&mut header[..1]) {
        Ok(0) => return Ok(None),
        Ok(_) => reader.read_exact(&mut header[1..])?,
        Err(error) => return Err(error.into()),
    }

    validate_header(&header)?;
    let declared = payload_length(&header)?;

    let mut payload = vec![0_u8; declared];
    reader.read_exact(&mut payload)?;
    Ok(Some(serde_json::from_slice(&payload)?))
}

fn validate_header(header: &[u8]) -> Result<(), ProtocolError> {
    debug_assert!(header.len() >= HEADER_BYTES);
    if header[0..4] != MAGIC || header[6..8] != [0, 0] {
        return Err(ProtocolError::InvalidMagic);
    }
    let version = u16::from_be_bytes([header[4], header[5]]);
    if version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(version));
    }
    let _ = payload_length(header)?;
    Ok(())
}

fn payload_length(header: &[u8]) -> Result<usize, ProtocolError> {
    debug_assert!(header.len() >= HEADER_BYTES);
    let declared = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if declared > MAX_PAYLOAD_BYTES {
        return Err(ProtocolError::Oversized {
            declared,
            maximum: MAX_PAYLOAD_BYTES,
        });
    }
    Ok(declared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use limen_core::SteamLibraryReport;
    use std::io::Cursor;

    #[test]
    fn unresolved_installs_do_not_change_the_older_app_wire_schema() {
        #[derive(Deserialize)]
        struct OlderReport {
            windows: Vec<GuestWindow>,
            apps: Option<Vec<LibraryApp>>,
        }
        let app = UnresolvedApp {
            discovery_id: format!("discovery-{}", "c".repeat(64)),
            display_name: "Installed app".into(),
            sources: vec![AppSource::Ea],
        };
        assert!(valid_unresolved_app(&app));
        let report = WindowReport {
            apps: Some(Vec::new()),
            unresolved_apps: Some(vec![app]),
            ..Default::default()
        };
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("needs-setup"));
        let older: OlderReport = serde_json::from_str(&json).unwrap();
        assert!(older.windows.is_empty() && older.apps.unwrap().is_empty());
        let old: WindowReport = serde_json::from_str(r#"{"windows":[],"message":""}"#).unwrap();
        assert!(old.unresolved_apps.is_none());
    }

    #[test]
    fn discovery_identity_is_inventory_only_and_never_claims_ready() {
        let mut app = LibraryApp {
            title_id: format!("discovery-{}", "a".repeat(64)),
            display_name: "Installed app".into(),
            installation_state: limen_core::AppInstallationState::NeedsSetup,
            sources: vec![AppSource::Ubisoft],
        };
        assert!(valid_library_app(&app));
        assert!(!valid_library_app_id(&app.title_id));
        app.installation_state = limen_core::AppInstallationState::Installed;
        assert!(!valid_library_app(&app));
        for id in ["discovery-../app", "discovery-", "discovery-ABC"] {
            assert!(!valid_discovery_app_id(id));
        }
    }

    #[test]
    fn app_inventory_and_actions_are_absent_on_old_guests() {
        let report: WindowReport = serde_json::from_str(r#"{"windows":[],"message":""}"#).unwrap();
        assert!(
            !report.app_launch_supported && !report.app_add_supported && !report.app_link_supported
        );
        assert!(report.apps.is_none() && report.app_result.is_none());
        let app = LibraryApp {
            title_id: format!("exe-{}", "a".repeat(64)),
            display_name: "Portable app".into(),
            installation_state: limen_core::AppInstallationState::Installed,
            sources: vec![AppSource::WindowsInstaller, AppSource::StartMenu],
        };
        assert!(valid_library_app(&app));
        let json = serde_json::to_value(&app).unwrap();
        assert!(json.get("path").is_none() && json.get("prefix").is_none());
        assert_eq!(serde_json::from_value::<LibraryApp>(json).unwrap(), app);
        for title_id in [
            "exe-../program",
            "steam-480",
            "exe-ABC",
            "",
            "exe-$(command)",
        ] {
            assert!(!valid_library_app_id(title_id));
        }
        for request in [
            WindowRequest::LaunchApp {
                title_id: app.title_id,
                request_id: 42,
            },
            WindowRequest::AddApp { request_id: 43 },
            WindowRequest::LinkApp {
                discovery_id: format!("discovery-{}", "a".repeat(64)),
                request_id: 44,
            },
        ] {
            let json = serde_json::to_vec(&request).unwrap();
            assert_eq!(
                serde_json::from_slice::<WindowRequest>(&json).unwrap(),
                request
            );
        }
    }

    #[test]
    fn guest_controls_old_report_does_not_advertise_new_actions() {
        let report: WindowReport = serde_json::from_str(r#"{"windows":[],"message":""}"#).unwrap();
        assert!(report.guest_controls.is_none());
        for (control, value) in [(GuestControl::Volume, 0), (GuestControl::Brightness, 20)] {
            let request = WindowRequest::SetGuestControl {
                control,
                value,
                request_id: 42,
            };
            let json = serde_json::to_value(&request).unwrap();
            assert_eq!(json["action"], "set-guest-control");
            assert_eq!(
                serde_json::from_value::<WindowRequest>(json).unwrap(),
                request
            );
        }
        assert!(!GuestControl::Brightness.accepts(19));
        assert!(!GuestControl::Volume.accepts(101));
    }

    #[test]
    fn guest_controls_report_preserves_optional_samples_and_correlated_results() {
        let report = WindowReport {
            guest_controls: Some(GuestControlsReport {
                volume: None,
                brightness: Some(80),
                sample_age_ms: Some(25),
                results: vec![GuestControlResult {
                    request_id: 42,
                    control: GuestControl::Volume,
                    value: 50,
                    message: "No audio sink".into(),
                    error: true,
                }],
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<WindowReport>(&json).unwrap(), report);
    }

    #[test]
    fn app_window_controls_round_trip_without_changing_older_reports() {
        let old: WindowReport = serde_json::from_str(r#"{"windows":[],"message":""}"#).unwrap();
        assert!(old.app_window_controls.is_none());
        assert!(
            !serde_json::to_string(&old)
                .unwrap()
                .contains("app_window_controls")
        );

        let report = WindowReport {
            app_window_controls: Some(AppWindowControls {
                version: APP_WINDOW_CONTROL_VERSION,
                activation_supported: true,
                windows: vec![
                    AppWindowState {
                        id: "session:7".into(),
                        minimized: false,
                        maximized: true,
                        capture_id: Some("compositor-capture-id".into()),
                        parent_id: Some("session:2".into()),
                        moving: None,
                    },
                    AppWindowState {
                        id: "session:2".into(),
                        minimized: false,
                        maximized: false,
                        capture_id: None,
                        parent_id: None,
                        moving: None,
                    },
                ],
                stream_version: None,
                streams: Vec::new(),
                resize_supported: false,
                drag_supported: false,
                policy_supported: false,
                apps: Vec::new(),
            }),
            ..old
        };
        let request = WindowRequest::AppWindowOperation {
            version: APP_WINDOW_CONTROL_VERSION,
            id: "session:7".into(),
            operation: AppWindowOperation::Unmaximize,
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["action"], "app-window-operation");
        assert_eq!(json["operation"], "unmaximize");
        let older_state: AppWindowState =
            serde_json::from_str(r#"{"id":"session:7","minimized":false,"maximized":true}"#)
                .unwrap();
        assert!(older_state.parent_id.is_none());
        for message in [
            Message::Request(Request {
                id: 42,
                command: RequestCommand::WindowControl { request },
            }),
            Message::Response(Response {
                id: 42,
                body: ResponseBody::Success {
                    payload: ResponsePayload::WindowControl {
                        report: Box::new(report),
                    },
                },
            }),
        ] {
            let encoded = encode_message(&message).unwrap();
            assert_eq!(
                read_message(&mut Cursor::new(encoded)).unwrap(),
                Some(message)
            );
        }
    }

    #[test]
    fn popup_streams_name_their_parent() {
        let wire = r#"{"id":"session:7/popup:2","stream":4,"generation":1,"width":200,"height":120,"stride":800,"format":875713112,"resources":[9,10],"x":50,"y":60,"layout_width":100,"layout_height":60,"parent_id":"session:7","popup":true}"#;
        let menu: AppWindowStream = serde_json::from_str(wire).unwrap();
        assert!(menu.is_valid() && menu.popup);
        assert_eq!(menu.parent_id.as_deref(), Some("session:7"));
        assert_eq!(serde_json::to_string(&menu).unwrap(), wire);
        let window = AppWindowStream {
            parent_id: None,
            popup: false,
            ..menu
        };
        assert!(
            !serde_json::to_string(&window)
                .unwrap()
                .contains("parent_id")
        );
        assert!(
            !serde_json::to_string(&window)
                .unwrap()
                .contains(r#""popup""#)
        );
        let repaint = WindowRequest::DesktopRepaint {
            version: APP_WINDOW_STREAM_VERSION,
        };
        assert_eq!(
            serde_json::to_string(&repaint).unwrap(),
            r#"{"action":"desktop-repaint","version":1}"#
        );
    }

    #[test]
    fn app_window_streams_round_trip_and_validate() {
        let stream = AppWindowStream {
            id: "session:7".into(),
            stream: 3,
            generation: 1,
            width: 696,
            height: 494,
            stride: 2784,
            format: u32::from_le_bytes(*b"XR24"),
            resources: vec![128, 130],
            x: 40,
            y: -12,
            layout_width: 348,
            layout_height: 247,
            parent_id: None,
            popup: false,
        };
        assert!(stream.is_valid());
        let controls = AppWindowControls {
            version: APP_WINDOW_CONTROL_VERSION,
            activation_supported: true,
            windows: Vec::new(),
            stream_version: Some(APP_WINDOW_STREAM_VERSION),
            streams: vec![stream.clone()],
            resize_supported: true,
            drag_supported: false,
            policy_supported: false,
            apps: Vec::new(),
        };
        let json = serde_json::to_string(&controls).unwrap();
        assert_eq!(
            serde_json::from_str::<AppWindowControls>(&json).unwrap(),
            controls
        );
        let older: AppWindowControls =
            serde_json::from_str(r#"{"version":1,"windows":[]}"#).unwrap();
        assert!(older.stream_version.is_none() && older.streams.is_empty());
        assert!(!serde_json::to_string(&older).unwrap().contains("stream"));
        for invalid in [
            AppWindowStream {
                stream: 0,
                ..stream.clone()
            },
            AppWindowStream {
                width: 0,
                ..stream.clone()
            },
            AppWindowStream {
                stride: 2783,
                ..stream.clone()
            },
            AppWindowStream {
                format: u32::from_le_bytes(*b"NV12"),
                ..stream.clone()
            },
            AppWindowStream {
                resources: Vec::new(),
                ..stream.clone()
            },
            AppWindowStream {
                resources: vec![1, 0],
                ..stream.clone()
            },
        ] {
            assert!(!invalid.is_valid(), "{invalid:?}");
        }
        for (request, wire) in [
            (
                WindowRequest::AppWindowStream {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: "session:7".into(),
                    stream_action: AppWindowStreamAction::Refresh,
                },
                r#"{"action":"app-window-stream","version":1,"id":"session:7","stream_action":"refresh"}"#,
            ),
            (
                WindowRequest::AppWindowMove {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: "session:7".into(),
                    x: 0,
                    y: -4,
                },
                r#"{"action":"app-window-move","version":1,"id":"session:7","x":0,"y":-4}"#,
            ),
            (
                WindowRequest::AppWindowResize {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: "session:7".into(),
                    width: 640,
                    height: 480,
                },
                r#"{"action":"app-window-resize","version":1,"id":"session:7","width":640,"height":480}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&request).unwrap(), wire);
            assert_eq!(
                serde_json::from_str::<WindowRequest>(wire).unwrap(),
                request
            );
        }
    }

    #[test]
    fn guest_tray_and_notifications_parse_from_a_report() {
        let report: WindowReport = serde_json::from_str(
            r#"{"windows":[],"message":"","tray":{"items":[{"key":":1.5/StatusNotifierItem","title":"Steam",
            "status":"Active","icon_id":"a","menu":[{"id":3,"label":"Exit","enabled":true},
            {"id":4,"separator":true},{"id":5,"label":"Mode","enabled":true,"check":true,
            "radio":true,"children":[]}],"extra":1}],"notifications":[{"serial":2,"app":"Steam",
            "desktop_entry":"steam","summary":"Friend online","body":"Alex"}]}}"#,
        )
        .unwrap();
        let tray = report.tray.unwrap();
        assert_eq!(tray.items[0].menu.len(), 3);
        assert!(tray.items[0].menu[1].separator);
        assert_eq!(tray.items[0].menu[2].check, Some(true));
        assert_eq!(tray.notifications[0].summary, "Friend online");
    }

    #[test]
    fn drag_and_policy_requests_round_trip() {
        for (request, wire) in [
            (
                WindowRequest::AppWindowPolicy {
                    version: APP_WINDOW_STREAM_VERSION,
                    policy: AppWindowExportPolicy::Requested,
                },
                r#"{"action":"app-window-policy","version":1,"policy":"requested"}"#,
            ),
            (
                WindowRequest::TrayAction {
                    version: 1,
                    key: ":1.5/StatusNotifierItem".into(),
                    menu: Some(3),
                    activate: false,
                },
                r#"{"action":"tray-action","version":1,"key":":1.5/StatusNotifierItem","menu":3}"#,
            ),
            (
                WindowRequest::AppWindowEndMove {
                    version: APP_WINDOW_STREAM_VERSION,
                },
                r#"{"action":"app-window-end-move","version":1}"#,
            ),
            (
                WindowRequest::AppWindowConceal {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: "session:7".into(),
                    hidden: true,
                },
                r#"{"action":"app-window-conceal","version":1,"id":"session:7","hidden":true}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&request).unwrap(), wire);
            assert_eq!(
                serde_json::from_str::<WindowRequest>(wire).unwrap(),
                request
            );
        }
    }

    #[test]
    fn overview_uses_window_control_without_input_events() {
        let request = Message::Request(Request {
            id: 42,
            command: RequestCommand::WindowControl {
                request: WindowRequest::Overview,
            },
        });
        let encoded = encode_message(&request).unwrap();
        let decoded = read_message(&mut Cursor::new(encoded)).unwrap();
        assert_eq!(decoded, Some(request));
    }

    #[test]
    fn legacy_hello_requests_no_new_feature_names() {
        let hello: RequestCommand = serde_json::from_str(
            r#"{"name":"hello","host_version":"test-build","minimum_protocol":2,"maximum_protocol":2}"#,
        )
        .unwrap();
        let RequestCommand::Hello {
            requested_features, ..
        } = &hello
        else {
            panic!("expected hello");
        };
        assert!(requested_features.is_empty());
        assert!(
            serde_json::to_value(hello)
                .unwrap()
                .get("requested_features")
                .is_none()
        );
    }

    #[test]
    fn gamepad_opt_in_decodes_with_the_previous_hello_schema() {
        // The old agent's internally tagged enum ignores unknown variant
        // fields, while its enum-valued feature list rejects unknown names.
        #[derive(Debug, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        enum OldFeature {
            WindowOverview,
        }
        #[derive(Deserialize)]
        #[serde(tag = "name", rename_all = "kebab-case")]
        enum OldCommand {
            Hello {
                host_version: String,
                minimum_protocol: u16,
                maximum_protocol: u16,
                requested_features: Vec<OldFeature>,
            },
        }
        let hello = RequestCommand::Hello {
            host_version: "new-host".into(),
            minimum_protocol: PROTOCOL_VERSION,
            maximum_protocol: PROTOCOL_VERSION,
            requested_features: vec![AgentFeature::WindowOverview],
            gamepad_forwarding: true,
            // Older agents ignore the field rather than fail on it.
            clipboard_images: true,
        };
        let encoded = serde_json::to_vec(&hello).unwrap();
        let OldCommand::Hello {
            host_version,
            minimum_protocol,
            maximum_protocol,
            requested_features,
        } = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(host_version, "new-host");
        assert_eq!(
            (minimum_protocol, maximum_protocol),
            (PROTOCOL_VERSION, PROTOCOL_VERSION)
        );
        assert!(matches!(
            requested_features.as_slice(),
            [OldFeature::WindowOverview]
        ));
        let mut bad: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        bad["requested_features"] = serde_json::json!(["gamepads"]);
        assert!(serde_json::from_value::<OldCommand>(bad).is_err());
    }

    fn ping() -> Message {
        Message::Request(Request {
            id: 42,
            command: RequestCommand::Ping { nonce: 7 },
        })
    }

    #[test]
    fn round_trips_the_optional_steam_library_response() {
        let message = Message::Response(Response {
            id: 3,
            body: ResponseBody::Success {
                payload: ResponsePayload::SteamLibrary {
                    library: Box::new(SteamLibraryReport::unavailable()),
                },
            },
        });
        let encoded = encode_message(&message).unwrap();
        assert_eq!(
            read_message(&mut Cursor::new(encoded)).unwrap(),
            Some(message)
        );
    }

    #[test]
    fn round_trips_a_message() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &ping()).unwrap();
        assert_eq!(read_message(&mut Cursor::new(bytes)).unwrap(), Some(ping()));
    }

    #[test]
    fn clean_eof_is_not_an_error() {
        assert_eq!(read_message(&mut Cursor::new(Vec::new())).unwrap(), None);
    }

    #[test]
    fn rejects_an_oversized_frame_before_allocating_it() {
        let mut header = [0_u8; HEADER_BYTES];
        header[0..4].copy_from_slice(&MAGIC);
        header[4..6].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
        let declared = u32::try_from(MAX_PAYLOAD_BYTES + 1).unwrap();
        header[8..12].copy_from_slice(&declared.to_be_bytes());
        let error = read_message(&mut Cursor::new(header)).unwrap_err();
        assert!(matches!(error, ProtocolError::Oversized { .. }));
    }

    #[test]
    fn rejects_an_unsupported_frame_version() {
        let mut header = [0_u8; HEADER_BYTES];
        header[0..4].copy_from_slice(&MAGIC);
        header[4..6].copy_from_slice(&(PROTOCOL_VERSION + 1).to_be_bytes());
        let error = read_message(&mut Cursor::new(header)).unwrap_err();
        assert!(matches!(error, ProtocolError::UnsupportedVersion(_)));
    }

    #[test]
    fn incrementally_decodes_every_possible_split() {
        let frame = encode_message(&ping()).unwrap();
        for split in 0..=frame.len() {
            let mut decoder = FrameDecoder::new();
            decoder.push(&frame[..split]).unwrap();
            assert_eq!(
                decoder.next_message().unwrap(),
                (split == frame.len()).then(ping)
            );
            decoder.push(&frame[split..]).unwrap();
            if split != frame.len() {
                assert_eq!(decoder.next_message().unwrap(), Some(ping()));
            }
            assert_eq!(decoder.buffered_bytes(), 0);
        }
    }

    #[test]
    fn incrementally_decodes_back_to_back_frames() {
        let mut bytes = encode_message(&ping()).unwrap();
        bytes.extend_from_slice(&encode_message(&ping()).unwrap());
        let first_len = encode_message(&ping()).unwrap().len();
        let mut decoder = FrameDecoder::new();
        decoder.push(&bytes[..first_len]).unwrap();
        assert_eq!(decoder.next_message().unwrap(), Some(ping()));
        decoder.push(&bytes[first_len..]).unwrap();
        assert_eq!(decoder.next_message().unwrap(), Some(ping()));
        assert_eq!(decoder.next_message().unwrap(), None);
    }

    #[test]
    fn incremental_decoder_is_bounded() {
        let mut decoder = FrameDecoder::new();
        let error = decoder.push(&vec![0; MAX_FRAME_BYTES + 1]).unwrap_err();
        assert!(matches!(error, ProtocolError::BufferLimit { .. }));
    }
}
