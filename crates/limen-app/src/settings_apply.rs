//! When each saved setting reaches a running Limen.
//!
//! Settings either apply at once (Home presentation, clipboard, shared
//! folders, updates, privacy), at the next app launch (graphics routes and
//! renderer options, read by each new program), or only when the VM boots
//! again. The last group is listed here field by field, from what the boot
//! request fixes: VM devices and sizes, kernel arguments the guest reads at
//! boot, and the desktop session's start environment.

use limen_core::{AppPreferences, DisplayPreferences, GraphicsPreferences, VmPreferences};

/// Settings labels, as the Settings rows name them, whose saved value
/// differs from the running VM's and that only a VM restart can apply.
#[must_use]
pub fn restart_changes(running: &AppPreferences, saved: &AppPreferences) -> Vec<&'static str> {
    // Exhaustive on purpose: a new field must be classified here.
    let VmPreferences {
        cpus,
        memory_mib,
        graphics_memory_mib,
        networking,
        local_network,
        developer_ssh,
        developer_console,
        audio,
        input,
        clipboard: _,      // Live: presentation broker clipboard mode.
        fex_cache_policy,  // limen-runtime-init configure_fex_cache at boot.
        shared_folders: _, // Live: the VMM rereads the share list.
        game_logs,         // Kernel-argument environment for every process.
        disk_gib,          // Grown before boot; virtio-blk capacity is fixed.
    } = &saved.vm;
    let DisplayPreferences {
        fullscreen: _, // Used when Limen starts.
        width: _,      // Live within Home's surface pool; see `resolution_fits`.
        height: _,
        retina_scale,     // limen.desktop_scale: labwc and Xwayland at session start.
        refresh_hz: _,    // Live: presentation broker refresh request.
        resize_policy: _, // Live: Home window and presentation host.
        app_windows: _,   // Live: Home and the guest export policy.
        display_id: _,    // Not set from Settings.
    } = &saved.display;
    // Graphics has a private legacy field, so this one can't be exhaustive.
    // Routes, objectives and options are read per launch; catalogue options
    // marked restart_required are reported by SettingsModel.
    let GraphicsPreferences {
        desktop, // limen.desktop_profile and the desktop renderer.
        ..
    } = &saved.graphics;
    let vm = &running.vm;
    let mut changed = Vec::new();
    let mut note = |differs: bool, label: &'static str| {
        if differs && !changed.contains(&label) {
            changed.push(label);
        }
    };
    note(*cpus != vm.cpus, "CPU cores");
    note(*memory_mib != vm.memory_mib, "Memory");
    note(
        *graphics_memory_mib != vm.graphics_memory_mib,
        "Graphics memory",
    );
    note(
        *networking != vm.networking || *local_network != vm.local_network,
        "Internet access",
    );
    note(*audio != vm.audio, "Sound");
    note(*input != vm.input, "Keyboard and mouse");
    note(*disk_gib != vm.disk_gib, "Disk size");
    note(
        *retina_scale != running.display.retina_scale,
        "Interface scale",
    );
    note(*desktop != running.graphics.desktop, "Desktop graphics");
    note(
        *fex_cache_policy != vm.fex_cache_policy,
        "Translation cache",
    );
    note(*game_logs != vm.game_logs, "Detailed app logs");
    note(*developer_ssh != vm.developer_ssh, "SSH access");
    note(
        *developer_console != vm.developer_console,
        "Recovery console",
    );
    changed
}

/// A fixed guest size can change live only inside the `IOSurface` pool Home
/// registered when the session started.
#[must_use]
pub const fn resolution_fits(capacity: (u32, u32), size: (u32, u32)) -> bool {
    size.0 <= capacity.0 && size.1 <= capacity.1
}

/// What Settings says after a save.
///
/// `restart` lists settings waiting for a VM restart, `live` describes a
/// change that already took effect, `next_launch` one that new apps pick up.
#[must_use]
pub fn saved_message(
    vm_running: bool,
    restart: &[&str],
    live: Option<&str>,
    next_launch: Option<&str>,
) -> String {
    if !vm_running {
        return "Saved.".to_owned();
    }
    if !restart.is_empty() {
        return restart_notice(restart);
    }
    live.or(next_launch).unwrap_or("Saved.").to_owned()
}

/// "Saved. Restart Limen to apply Memory and Sound."
#[must_use]
pub fn restart_notice(restart: &[&str]) -> String {
    let list = match restart {
        [] => return "Saved.".to_owned(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    format!("Saved. Restart Limen to apply {list}.")
}

/// The question Restart Now asks while an app is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartPrompt {
    pub title: &'static str,
    pub message: &'static str,
    pub confirm: &'static str,
    pub cancel: &'static str,
}

/// Restart Now asks first only while an app runs; otherwise it restarts.
#[must_use]
pub const fn restart_prompt(app_running: bool) -> Option<RestartPrompt> {
    if app_running {
        Some(RestartPrompt {
            title: "Restart Limen?",
            message: "An app is running. It will close, and unsaved progress may be lost.",
            confirm: "Restart",
            cancel: "Cancel",
        })
    } else {
        None
    }
}

/// The running VM's settings, and whether a clean shutdown should start it
/// again.
#[derive(Debug, Default)]
pub struct RestartState {
    running: Option<AppPreferences>,
    /// Live settings the running session couldn't take.
    not_applied: Vec<&'static str>,
    restart_requested: bool,
}

impl RestartState {
    /// A VM started with these settings.
    pub fn started(&mut self, preferences: &AppPreferences) {
        let mut preferences = preferences.clone();
        preferences.graphics.launch_override = None;
        self.running = Some(preferences);
        self.not_applied.clear();
    }

    /// A live setting, by row label, did or didn't reach the session.
    pub fn set_applied(&mut self, label: &'static str, applied: bool) {
        self.not_applied.retain(|pending| *pending != label);
        if !applied && self.running.is_some() {
            self.not_applied.push(label);
        }
    }

    /// Settings waiting for a restart; empty when no VM runs.
    #[must_use]
    pub fn pending(&self, saved: &AppPreferences) -> Vec<&'static str> {
        let Some(running) = &self.running else {
            return Vec::new();
        };
        let mut changed = restart_changes(running, saved);
        changed.extend(&self.not_applied);
        changed
    }

    /// Restart Now asked the VM to shut down.
    pub fn request_restart(&mut self) {
        self.restart_requested = true;
    }

    #[must_use]
    pub const fn restart_requested(&self) -> bool {
        self.restart_requested
    }

    /// The VM exited. True when it should start again: Restart Now asked
    /// and the shutdown was clean. A failed exit never restarts.
    pub fn stopped(&mut self, clean: bool) -> bool {
        self.running = None;
        self.not_applied.clear();
        std::mem::take(&mut self.restart_requested) && clean
    }

    /// Restart Now's shutdown didn't start.
    pub fn cancel_restart(&mut self) {
        self.restart_requested = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use limen_core::{
        AppWindowMode, ClipboardSharing, DesktopProfile, FexCachePolicy, GameLogs, ResizePolicy,
        RetinaScale,
    };

    fn preferences() -> AppPreferences {
        AppPreferences::default()
    }

    #[test]
    fn live_and_per_launch_settings_never_ask_for_a_restart() {
        let running = preferences();
        let mut saved = running.clone();
        saved.vm.clipboard = ClipboardSharing::Off;
        saved.vm.shared_folders.push(limen_core::SharedFolder {
            name: "Games".into(),
            path: "/Volumes/Games".into(),
            read_only: true,
        });
        saved.display.width = 1920;
        saved.display.height = 1080;
        saved.display.refresh_hz = 120;
        saved.display.fullscreen = !running.display.fullscreen;
        saved.display.resize_policy = match running.display.resize_policy {
            ResizePolicy::Fixed => ResizePolicy::FollowWindow,
            ResizePolicy::FollowWindow => ResizePolicy::Fixed,
        };
        saved.display.app_windows = AppWindowMode::Always;
        saved.updates.check_at_startup = !running.updates.check_at_startup;
        saved
            .graphics
            .api_stacks
            .insert(limen_core::GraphicsApiFamily::D3d11, "dxvk-moltenvk".into());
        saved.graphics.option_values.insert(
            "reported-gpu".into(),
            limen_core::GraphicsOptionValue::Choice("amd-rx-6800".into()),
        );
        assert!(restart_changes(&running, &saved).is_empty());
    }

    #[test]
    fn boot_settings_ask_for_a_restart_by_their_row_label() {
        let running = preferences();
        let mut saved = running.clone();
        saved.vm.cpus += 1;
        saved.vm.memory_mib += 1024;
        saved.vm.graphics_memory_mib = 4096;
        saved.vm.networking = !running.vm.networking;
        saved.vm.local_network = !running.vm.local_network;
        saved.vm.audio = !running.vm.audio;
        saved.vm.input = !running.vm.input;
        saved.vm.disk_gib += 100;
        saved.display.retina_scale = match running.display.retina_scale {
            RetinaScale::Standard => RetinaScale::Retina,
            RetinaScale::Retina => RetinaScale::Standard,
        };
        saved.graphics.desktop = if running.graphics.desktop == DesktopProfile::VirglCgl {
            DesktopProfile::default()
        } else {
            DesktopProfile::VirglCgl
        };
        saved.vm.fex_cache_policy = if running.vm.fex_cache_policy == FexCachePolicy::Off {
            FexCachePolicy::Persistent
        } else {
            FexCachePolicy::Off
        };
        saved.vm.game_logs = if running.vm.game_logs == GameLogs::Verbose {
            GameLogs::default()
        } else {
            GameLogs::Verbose
        };
        saved.vm.developer_ssh = !running.vm.developer_ssh;
        saved.vm.developer_console = !running.vm.developer_console;
        assert_eq!(
            restart_changes(&running, &saved),
            [
                "CPU cores",
                "Memory",
                "Graphics memory",
                "Internet access",
                "Sound",
                "Keyboard and mouse",
                "Disk size",
                "Interface scale",
                "Desktop graphics",
                "Translation cache",
                "Detailed app logs",
                "SSH access",
                "Recovery console",
            ]
        );
    }

    #[test]
    fn messages_say_when_a_save_applies() {
        assert_eq!(saved_message(false, &["Memory"], None, None), "Saved.");
        assert_eq!(
            saved_message(true, &["Memory"], Some("Switching to 120 Hz…"), None),
            "Saved. Restart Limen to apply Memory."
        );
        assert_eq!(
            saved_message(true, &[], Some("Saved. Applied."), Some("next")),
            "Saved. Applied."
        );
        assert_eq!(saved_message(true, &[], None, Some("next")), "next");
        assert_eq!(saved_message(true, &[], None, None), "Saved.");
        assert_eq!(
            restart_notice(&["CPU cores", "Memory", "Sound"]),
            "Saved. Restart Limen to apply CPU cores, Memory and Sound."
        );
    }

    #[test]
    fn restart_now_asks_only_while_an_app_runs() {
        assert!(restart_prompt(false).is_none());
        assert_eq!(restart_prompt(true).unwrap().confirm, "Restart");
    }

    #[test]
    fn pending_restarts_follow_the_running_vm_and_restart_only_after_a_clean_stop() {
        let mut state = RestartState::default();
        let mut saved = preferences();
        saved.vm.cpus += 1;
        assert!(state.pending(&saved).is_empty(), "no VM, nothing pending");
        state.started(&preferences());
        assert_eq!(state.pending(&saved), ["CPU cores"]);
        state.set_applied("Resolution", false);
        state.set_applied("Resolution", false);
        assert_eq!(state.pending(&saved), ["CPU cores", "Resolution"]);
        // A size that fits clears it.
        state.set_applied("Resolution", true);
        assert_eq!(state.pending(&saved), ["CPU cores"]);
        state.set_applied("App windows", false);

        state.request_restart();
        assert!(!state.stopped(false), "a failed exit never restarts");
        assert!(state.pending(&saved).is_empty());
        state.started(&saved);
        state.request_restart();
        assert!(state.stopped(true));
        assert!(!state.restart_requested());
        assert!(!state.stopped(true), "one restart per request");
    }

    #[test]
    fn a_fixed_size_changes_live_only_inside_the_surface_pool() {
        assert!(resolution_fits((3024, 1964), (2560, 1440)));
        assert!(!resolution_fits((3024, 1964), (3840, 2160)));
    }
}
