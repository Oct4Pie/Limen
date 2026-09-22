//! The `AppKit` boundary for Asterion's Home, Settings, and Library windows.
//!
//! Its controls never calculate a graphics stack or write a preferences file
//! themselves. `SettingsModel` owns those two responsibilities.

use crate::presentation_host::HomePresentationHost;
use anyhow::{Context, Result};
use asterion_app::settings_model::{SettingsModel, default_application_support};
use asterion_app::{
    bundle_resources::BundleResources,
    disk_store::{DiskStore, PreparedDisk},
    library_model::{LibraryModel, LibrarySnapshot},
    library_presentation::LibraryPresentation,
    vm_controller::{VmController, VmProcessObservation},
};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::AnyObject,
    runtime::ProtocolObject, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply, NSBackingStoreType, NSButton, NSMenu, NSMenuItem, NSPopUpButton,
    NSTextField, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSBundle, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSSize, NSString,
};
use std::{
    cell::{OnceCell, RefCell},
    ffi::OsString,
    path::{Path, PathBuf},
};

struct SettingsViews {
    window: Retained<NSWindow>,
    vm: Retained<NSTextField>,
    display: Retained<NSTextField>,
    graphics: Retained<NSTextField>,
    library: Retained<NSTextField>,
    preferences: PreferencePickers,
    message: Retained<NSTextField>,
}

/// The primary Asterion window.  This is deliberately separate from Settings:
/// lifecycle belongs in the app's Home, while settings only edit the next safe
/// launch configuration.
struct HomeViews {
    window: Retained<NSWindow>,
    presentation: HomePresentationHost,
    state: Retained<NSTextField>,
    vm: Retained<NSTextField>,
    display: Retained<NSTextField>,
    graphics: Retained<NSTextField>,
    library: Retained<NSTextField>,
}

/// Native Home/Library controls. The title picker only contains guest-observed
/// titles, and its stack picker only contains guest-qualified stacks.
struct LibraryViews {
    window: Retained<NSWindow>,
    summary: Retained<NSTextField>,
    graphics_stacks: Retained<NSTextField>,
    titles: Retained<NSTextField>,
    title_picker: Retained<NSPopUpButton>,
    stack_picker: Retained<NSPopUpButton>,
    selection_message: Retained<NSTextField>,
    selected_title_id: RefCell<Option<String>>,
}

struct PreferencePickers {
    graphics_stack: Retained<NSPopUpButton>,
    resolution: Retained<NSPopUpButton>,
    retina_scale: Retained<NSPopUpButton>,
    fullscreen: Retained<NSPopUpButton>,
    resize_policy: Retained<NSPopUpButton>,
    refresh_target: Retained<NSPopUpButton>,
    vm_resources: Retained<NSPopUpButton>,
    networking: Retained<NSPopUpButton>,
    audio: Retained<NSPopUpButton>,
    input: Retained<NSPopUpButton>,
    fex_cache_policy: Retained<NSPopUpButton>,
    graphics_options: Vec<GraphicsOptionPicker>,
}

struct MachinePickers {
    vm_resources: Retained<NSPopUpButton>,
    networking: Retained<NSPopUpButton>,
    audio: Retained<NSPopUpButton>,
    input: Retained<NSPopUpButton>,
    fex_cache_policy: Retained<NSPopUpButton>,
}

struct DisplayPickers {
    resolution: Retained<NSPopUpButton>,
    retina_scale: Retained<NSPopUpButton>,
    fullscreen: Retained<NSPopUpButton>,
    resize_policy: Retained<NSPopUpButton>,
    refresh_target: Retained<NSPopUpButton>,
}

struct GraphicsPickers {
    graphics_stack: Retained<NSPopUpButton>,
    options: Vec<GraphicsOptionPicker>,
}

struct GraphicsOptionPicker {
    id: String,
    picker: Retained<NSPopUpButton>,
}

struct AppDelegateIvars {
    model: RefCell<Option<SettingsModel>>,
    home_views: OnceCell<HomeViews>,
    settings_views: OnceCell<SettingsViews>,
    library_views: OnceCell<LibraryViews>,
    resources: BundleResources,
    disks: DiskStore,
    application_support: PathBuf,
    controller: RefCell<VmController>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the instance is
    // confined to AppKit's main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    struct AppDelegate;

    // SAFETY: NSObjectProtocol has no additional safety requirements.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: All selectors below have AppKit's `IBAction` signature.
    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationShouldTerminate:))]
        fn application_should_terminate(
            &self,
            _application: &NSApplication,
        ) -> NSApplicationTerminateReply {
            if self.vm_is_inactive() {
                NSApplicationTerminateReply::TerminateNow
            } else {
                self.refresh(
                    "The VM is still active. Shut it down from the guest window, then check its status.",
                );
                NSApplicationTerminateReply::TerminateCancel
            }
        }

        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, notification: &NSNotification) {
            let app = notification
                .object()
                .and_then(|object| object.downcast::<NSApplication>().ok())
                .expect("AppKit launch notification must name NSApplication");
            let mtm = self.mtm();
            let views = self.create_home_window(mtm);
            app.setMainMenu(Some(&self.create_main_menu(mtm)));
            views.window.makeKeyAndOrderFront(None);
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            self.refresh("Ready to start your Asterion VM.");
        }
    }

    // SAFETY: Closing the only Settings window terminates this standalone app.
    unsafe impl NSWindowDelegate for AppDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _window: &NSWindow) -> bool {
            if self.vm_is_inactive() {
                true
            } else {
                self.refresh(
                    "The VM is still active. Shut it down from the guest window, then check its status.",
                );
                false
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }

    impl AppDelegate {
        #[unsafe(method(cycleResolution:))]
        fn cycle_resolution(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.cycle_resolution();
                Ok(())
            });
        }

        #[unsafe(method(toggleRetina:))]
        fn toggle_retina(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.toggle_retina_scale();
                Ok(())
            });
        }

        #[unsafe(method(toggleFullscreen:))]
        fn toggle_fullscreen(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.toggle_fullscreen();
                Ok(())
            });
        }

        #[unsafe(method(toggleResizePolicy:))]
        fn toggle_resize_policy(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.toggle_resize_policy();
                Ok(())
            });
        }

        #[unsafe(method(cycleRefreshTarget:))]
        fn cycle_refresh_target(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.cycle_refresh_target();
                Ok(())
            });
        }

        #[unsafe(method(cycleVmResources:))]
        fn cycle_vm_resources(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.cycle_vm_resources();
                Ok(())
            });
        }

        #[unsafe(method(toggleNetworking:))]
        fn toggle_networking(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.toggle_networking();
                Ok(())
            });
        }

        #[unsafe(method(toggleAudio:))]
        fn toggle_audio(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.toggle_audio();
                Ok(())
            });
        }

        #[unsafe(method(toggleInput:))]
        fn toggle_input(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.toggle_input();
                Ok(())
            });
        }

        #[unsafe(method(selectGraphicsStack:))]
        fn select_graphics_stack(&self, _sender: &AnyObject) {
            let selected = self
                .ivars()
                .settings_views
                .get()
                .map_or(-1, |views| views.preferences.graphics_stack.indexOfSelectedItem());
            match usize::try_from(selected).context("no graphics stack was selected") {
                Ok(index) => self.change(|model| model.select_graphics_stack(index)),
                Err(error) => {
                    self.refresh(&format!("Could not select graphics stack: {error:#}"));
                }
            }
        }

        #[unsafe(method(selectResolution:))]
        fn select_resolution(&self, _sender: &AnyObject) {
            self.change_selected(|views| &views.preferences.resolution, SettingsModel::select_resolution);
        }

        #[unsafe(method(selectRetinaScale:))]
        fn select_retina_scale(&self, _sender: &AnyObject) {
            self.change_selected(|views| &views.preferences.retina_scale, SettingsModel::select_retina_scale);
        }

        #[unsafe(method(selectFullscreen:))]
        fn select_fullscreen(&self, _sender: &AnyObject) {
            self.change_selected(|views| &views.preferences.fullscreen, SettingsModel::select_fullscreen);
        }

        #[unsafe(method(selectResizePolicy:))]
        fn select_resize_policy(&self, _sender: &AnyObject) {
            self.change_selected(
                |views| &views.preferences.resize_policy,
                SettingsModel::select_resize_policy,
            );
        }

        #[unsafe(method(selectRefreshTarget:))]
        fn select_refresh_target(&self, _sender: &AnyObject) {
            self.change_selected(
                |views| &views.preferences.refresh_target,
                SettingsModel::select_refresh_target,
            );
        }

        #[unsafe(method(selectVmResources:))]
        fn select_vm_resources(&self, _sender: &AnyObject) {
            self.change_selected(|views| &views.preferences.vm_resources, SettingsModel::select_vm_resources);
        }

        #[unsafe(method(selectNetworking:))]
        fn select_networking(&self, _sender: &AnyObject) {
            self.change_selected(|views| &views.preferences.networking, SettingsModel::select_networking);
        }

        #[unsafe(method(selectAudio:))]
        fn select_audio(&self, _sender: &AnyObject) {
            self.change_selected(|views| &views.preferences.audio, SettingsModel::select_audio);
        }

        #[unsafe(method(selectInput:))]
        fn select_input(&self, _sender: &AnyObject) {
            self.change_selected(|views| &views.preferences.input, SettingsModel::select_input);
        }

        #[unsafe(method(selectFexCachePolicy:))]
        fn select_fex_cache_policy(&self, _sender: &AnyObject) {
            self.change_selected(
                |views| &views.preferences.fex_cache_policy,
                SettingsModel::select_fex_cache_policy,
            );
        }

        #[unsafe(method(selectGraphicsOption:))]
        fn select_graphics_option(&self, sender: &AnyObject) {
            // Each catalogue option picker carries its stable position in the
            // catalogue as an AppKit tag. The model still applies by option
            // ID, so the UI never turns a popup selection into an env var.
            let option = self
                .ivars()
                .settings_views
                .get()
                .and_then(|views| {
                    let index: isize = unsafe { msg_send![sender, tag] };
                    usize::try_from(index)
                        .ok()
                        .and_then(|index| views.preferences.graphics_options.get(index))
                        .map(|option| option.id.clone())
                });
            let selected: isize = unsafe { msg_send![sender, indexOfSelectedItem] };
            let result = option
                .context("graphics option picker was released")
                .and_then(|option| {
                    usize::try_from(selected).context("no graphics option value was selected").map(
                        |selected| (option, selected),
                    )
                });
            match result {
                Ok((option, selected)) => {
                    self.change(|model| model.select_graphics_option(&option, selected));
                }
                Err(error) => self.refresh(&format!("Could not select graphics option: {error:#}")),
            }
        }

        #[unsafe(method(cycleDrawableDepth:))]
        fn cycle_drawable_depth(&self, _sender: &AnyObject) {
            self.change(SettingsModel::cycle_drawable_depth);
        }

        #[unsafe(method(toggleGraphicsDiagnostics:))]
        fn toggle_graphics_diagnostics(&self, _sender: &AnyObject) {
            self.change(|model| {
                model.toggle_graphics_diagnostics();
                Ok(())
            });
        }

        #[unsafe(method(startVm:))]
        fn start_vm(&self, _sender: &AnyObject) {
            let result = (|| -> Result<String> {
                let (preferences, stack) = {
                    let mut model = self.ivars().model.borrow_mut();
                    let model = model
                        .as_mut()
                        .context("settings model was released")?;
                    model.save()?;
                    (model.preferences().clone(), model.selected_graphics_stack()?.clone())
                };
                let prepared = self.ivars().controller.borrow_mut().prepare_and_start(
                    &self.ivars().resources,
                    &self.ivars().disks,
                    &preferences,
                    &stack,
                )?;
                let disk = match prepared.disk {
                    PreparedDisk::Created(_) => "created a new private guest disk",
                    PreparedDisk::Existing(_) => "reopened the existing private guest disk",
                };
                Ok(format!(
                    "Starting {}. Asterion {disk}; the guest opens in its own window.",
                    stack.label
                ))
            })();
            match result {
                Ok(message) => self.refresh(&message),
                Err(error) => self.refresh(&format!("Could not start the VM: {error:#}")),
            }
        }

        #[unsafe(method(startSelectedGame:))]
        fn start_selected_game(&self, _sender: &AnyObject) {
            let result = (|| -> Result<String> {
                let snapshot = self.library_snapshot()?;
                let LibrarySnapshot::Reported(report) = &snapshot else {
                    anyhow::bail!("the guest has not reported an installed Steam library yet");
                };
                let title_id = self.selected_library_title_id(report)?;
                let launch = {
                    let controller = self.ivars().controller.borrow();
                    self.library_model()?.launch_configuration(
                        controller.steam_library(),
                        controller.capabilities(),
                        &title_id,
                    )?
                };
                let prepared = self.ivars().controller.borrow_mut().prepare_and_start_steam(
                    &self.ivars().resources,
                    &self.ivars().disks,
                    &launch.preferences,
                    &launch.stack,
                )?;
                let disk = match prepared.disk {
                    PreparedDisk::Created(_) => "created a new private guest disk",
                    PreparedDisk::Existing(_) => "reopened the existing private guest disk",
                };
                Ok(format!(
                    "Starting {} with {}. Steam opens after the desktop is ready; click Play there. Asterion {disk}.",
                    launch.display_name, launch.stack.label
                ))
            })();
            match result {
                Ok(message) => self.refresh(&message),
                Err(error) => self.set_library_message(&format!(
                    "Could not start the selected game profile: {error:#}"
                )),
            }
        }

        #[unsafe(method(stopVm:))]
        fn stop_vm(&self, _sender: &AnyObject) {
            let result = self
                .ivars()
                .controller
                .borrow_mut()
                .request_graceful_stop();
            match result {
                Ok(()) => self.refresh(
                    "Asked the guest to shut down cleanly. Asterion will wait for power-off.",
                ),
                Err(error) => self.refresh(&format!(
                    "Could not request guest shutdown: {error:#}. Use recovery only if it remains stuck."
                )),
            }
        }

        #[unsafe(method(checkVmStatus:))]
        fn check_vm_status(&self, _sender: &AnyObject) {
            match self.poll_vm_status_message() {
                Ok(message) => self.refresh(&message),
                Err(error) => self.refresh(&format!("Could not observe the VMM: {error:#}")),
            }
        }

        #[unsafe(method(refreshLibrary:))]
        fn refresh_library_action(&self, _sender: &AnyObject) {
            match self.poll_vm_status_message() {
                Ok(message) => self.refresh(&message),
                Err(error) => self.set_library_message(&format!(
                    "Could not refresh guest reports: {error:#}"
                )),
            }
        }

        #[unsafe(method(showLibrary:))]
        fn show_library(&self, _sender: &AnyObject) {
            let views = self.create_library_window(self.mtm());
            self.refresh_library();
            views.window.makeKeyAndOrderFront(None);
        }

        #[unsafe(method(showSettings:))]
        fn show_settings(&self, _sender: &AnyObject) {
            let views = self.create_settings_window(self.mtm());
            self.refresh("Settings apply to the next VM start.");
            views.window.makeKeyAndOrderFront(None);
        }

        #[unsafe(method(selectLibraryTitle:))]
        fn select_library_title(&self, _sender: &AnyObject) {
            let result = (|| -> Result<()> {
                let snapshot = self.library_snapshot()?;
                let LibrarySnapshot::Reported(report) = snapshot else {
                    anyhow::bail!("the guest has not reported a Steam library yet");
                };
                let views = self
                    .ivars()
                    .library_views
                    .get()
                    .context("library window is not open")?;
                let index = usize::try_from(views.title_picker.indexOfSelectedItem())
                    .context("no installed title was selected")?;
                let title = report
                    .titles
                    .get(index)
                    .context("selected title disappeared from the guest report")?;
                *views.selected_title_id.borrow_mut() = Some(title.title_id.clone());
                Ok(())
            })();
            match result {
                Ok(()) => self.refresh_library(),
                Err(error) => self.set_library_message(&format!("Could not select title: {error:#}")),
            }
        }

        #[unsafe(method(selectLibraryGraphicsStack:))]
        fn select_library_graphics_stack(&self, _sender: &AnyObject) {
            let result = (|| -> Result<String> {
                let snapshot = self.library_snapshot()?;
                let LibrarySnapshot::Reported(report) = &snapshot else {
                    anyhow::bail!("the guest has not reported a Steam library yet");
                };
                let views = self
                    .ivars()
                    .library_views
                    .get()
                    .context("library window is not open")?;
                let title_id = self.selected_library_title_id(report)?;
                let index = usize::try_from(views.stack_picker.indexOfSelectedItem())
                    .context("no graphics stack was selected")?;
                let stack = report
                    .graphics_stacks
                    .iter()
                    .filter(|stack| stack.selectable)
                    .nth(index)
                    .context("selected graphics stack disappeared from the guest report")?;
                self.library_model()?.set_title_graphics_stack(
                    &title_id,
                    &stack.id,
                    self.ivars().controller.borrow().capabilities(),
                )?;
                Ok(format!("Saved {} for {title_id}.", stack.label))
            })();
            match result {
                Ok(message) => {
                    self.refresh_library();
                    self.set_library_message(&message);
                }
                Err(error) => self.set_library_message(&format!(
                    "Could not save title graphics choice: {error:#}"
                )),
            }
        }

        #[unsafe(method(revertLibraryGraphicsStack:))]
        fn revert_library_graphics_stack(&self, _sender: &AnyObject) {
            let result = (|| -> Result<String> {
                let snapshot = self.library_snapshot()?;
                let LibrarySnapshot::Reported(report) = &snapshot else {
                    anyhow::bail!("the guest has not reported a Steam library yet");
                };
                let title_id = self.selected_library_title_id(report)?;
                self.library_model()?.revert_title_graphics_stack(&title_id)?;
                Ok(format!("Returned {title_id} to the app graphics default."))
            })();
            match result {
                Ok(message) => {
                    self.refresh_library();
                    self.set_library_message(&message);
                }
                Err(error) => self.set_library_message(&format!(
                    "Could not revert title graphics choice: {error:#}"
                )),
            }
        }
    }
);

impl AppDelegate {
    fn new(
        mtm: MainThreadMarker,
        model: SettingsModel,
        resources: BundleResources,
        disks: DiskStore,
        application_support: PathBuf,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(AppDelegateIvars {
            model: RefCell::new(Some(model)),
            home_views: OnceCell::new(),
            settings_views: OnceCell::new(),
            library_views: OnceCell::new(),
            resources,
            disks,
            application_support,
            controller: RefCell::new(VmController::new()),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn poll_vm_status_message(&self) -> Result<String> {
        let observation = self.ivars().controller.borrow_mut().poll()?;
        match observation {
            VmProcessObservation::Running => {
                Ok(match self.ivars().controller.borrow().lifecycle() {
                    asterion_core::VmLifecycleState::DesktopReady => {
                        "The unprivileged guest desktop reported ready."
                    }
                    asterion_core::VmLifecycleState::Booting => {
                        "The VMM is running; waiting for the guest desktop readiness marker."
                    }
                    _ => "The VMM is running.",
                }
                .to_owned())
            }
            VmProcessObservation::Exited(status) if status.success() => {
                Ok("The VMM stopped cleanly.".to_owned())
            }
            VmProcessObservation::Exited(status) => Ok(format!("The VMM failed: {status}")),
        }
    }

    fn vm_is_inactive(&self) -> bool {
        matches!(
            self.ivars().controller.borrow().lifecycle(),
            asterion_core::VmLifecycleState::Stopped
                | asterion_core::VmLifecycleState::Failed { .. }
        )
    }

    /// Build the app menu explicitly instead of relying on a shell-created
    /// menu bar. Finder/Dock launches then get the normal Settings (Command-,)
    /// and Quit (Command-Q) commands, with Quit still going through the same
    /// safe active-VM guard as closing Home.
    fn create_main_menu(&self, mtm: MainThreadMarker) -> Retained<NSMenu> {
        let main_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Main"));
        let app_menu_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("Asterion"),
                None,
                &NSString::from_str(""),
            )
        };
        let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("Asterion"));
        let settings = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("Settings…"),
                Some(sel!(showSettings:)),
                &NSString::from_str(","),
            )
        };
        // SAFETY: AppDelegate implements `showSettings:` and remains retained
        // by NSApplication for the lifetime of its menu.
        unsafe { settings.setTarget(Some(self)) };
        app_menu.addItem(&settings);
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let quit = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("Quit Asterion"),
                Some(sel!(terminate:)),
                &NSString::from_str("q"),
            )
        };
        app_menu.addItem(&quit);
        app_menu_item.setSubmenu(Some(&app_menu));
        main_menu.addItem(&app_menu_item);
        main_menu
    }

    fn create_home_window(&self, mtm: MainThreadMarker) -> &HomeViews {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(760.0, 620.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("Asterion"));
        window.center();
        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        let content = window
            .contentView()
            .expect("Asterion Home window must have a view");

        Self::add_label(&content, mtm, "Asterion", 552.0);
        let state = Self::add_multiline_label(&content, mtm, "Your VM is stopped.", 496.0, 42.0);
        Self::add_label(&content, mtm, "Next launch", 456.0);
        let vm = Self::add_multiline_label(&content, mtm, "", 414.0, 34.0);
        let display = Self::add_multiline_label(&content, mtm, "", 372.0, 34.0);
        let graphics = Self::add_multiline_label(&content, mtm, "", 330.0, 34.0);
        let library = Self::add_multiline_label(&content, mtm, "", 288.0, 34.0);
        Self::add_label(
            &content,
            mtm,
            "Guest display surface — Home owns this Metal layer; frame transport is initializing.",
            252.0,
        );
        let display_preferences = self
            .ivars()
            .model
            .borrow()
            .as_ref()
            .expect("SettingsModel must outlive Home")
            .preferences()
            .display
            .clone();
        let presentation = HomePresentationHost::new(
            mtm,
            NSRect::new(NSPoint::new(24.0, 0.0), NSSize::new(712.0, 232.0)),
            &display_preferences,
        )
        .expect("Asterion Home needs a Metal presentation host");
        content.addSubview(presentation.view());
        Self::add_button_at(self, &content, mtm, "Start VM", 28.0, 82.0, sel!(startVm:));
        Self::add_button_at(
            self,
            &content,
            mtm,
            "Shut Down Guest",
            274.0,
            82.0,
            sel!(stopVm:),
        );
        Self::add_button_at(
            self,
            &content,
            mtm,
            "Check Status",
            520.0,
            82.0,
            sel!(checkVmStatus:),
        );
        Self::add_button_at(
            self,
            &content,
            mtm,
            "Library",
            28.0,
            40.0,
            sel!(showLibrary:),
        );
        Self::add_button_at(
            self,
            &content,
            mtm,
            "Settings…",
            274.0,
            40.0,
            sel!(showSettings:),
        );

        self.ivars().home_views.get_or_init(|| HomeViews {
            window,
            presentation,
            state,
            vm,
            display,
            graphics,
            library,
        })
    }

    fn create_settings_window(&self, mtm: MainThreadMarker) -> &SettingsViews {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(680.0, 796.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("Asterion Settings"));
        window.center();
        let content = window
            .contentView()
            .expect("settings window must have a view");

        let vm = Self::add_label(&content, mtm, "Virtual machine", 674.0);
        let display = Self::add_label(&content, mtm, "Display", 456.0);
        let graphics = Self::add_label(&content, mtm, "Graphics", 238.0);
        let library = Self::add_label(
            &content,
            mtm,
            "Library: not reported by the guest yet.",
            84.0,
        );
        let message = Self::add_label(&content, mtm, "", 42.0);

        let preferences = self.add_preference_pickers(&content, mtm);

        self.ivars().settings_views.get_or_init(|| SettingsViews {
            window,
            vm,
            display,
            graphics,
            library,
            preferences,
            message,
        })
    }

    fn create_library_window(&self, mtm: MainThreadMarker) -> &LibraryViews {
        self.ivars().library_views.get_or_init(|| {
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(720.0, 560.0)),
                    NSWindowStyleMask::Titled
                        | NSWindowStyleMask::Closable
                        | NSWindowStyleMask::Miniaturizable,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            // The delegate owns this window for the entire app lifetime, so a
            // close simply hides it and Show Library can present the same
            // live report again.
            unsafe { window.setReleasedWhenClosed(false) };
            window.setTitle(&NSString::from_str("Asterion Library"));
            window.center();
            let content = window
                .contentView()
                .expect("library window must have a view");
            Self::add_label(&content, mtm, "Steam library", 512.0);
            let summary = Self::add_multiline_label(&content, mtm, "", 454.0, 52.0);
            Self::add_label(
                &content,
                mtm,
                "Graphics stacks reported by this guest",
                422.0,
            );
            let graphics_stacks = Self::add_multiline_label(&content, mtm, "", 284.0, 130.0);
            Self::add_label(
                &content,
                mtm,
                "Installed titles and their next-session stack",
                250.0,
            );
            let titles = Self::add_multiline_label(&content, mtm, "", 188.0, 54.0);
            let title_picker =
                self.add_empty_picker(&content, mtm, "Title", 150.0, sel!(selectLibraryTitle:));
            let stack_picker = self.add_empty_picker(
                &content,
                mtm,
                "Graphics stack",
                114.0,
                sel!(selectLibraryGraphicsStack:),
            );
            Self::add_button(
                self,
                &content,
                mtm,
                "Start Selected Game",
                76.0,
                sel!(startSelectedGame:),
            );
            Self::add_button(
                self,
                &content,
                mtm,
                "Refresh Library",
                42.0,
                sel!(refreshLibrary:),
            );
            Self::add_button(
                self,
                &content,
                mtm,
                "Use App Default",
                76.0,
                sel!(revertLibraryGraphicsStack:),
            );
            let selection_message = Self::add_multiline_label(&content, mtm, "", 4.0, 32.0);
            LibraryViews {
                window,
                summary,
                graphics_stacks,
                titles,
                title_picker,
                stack_picker,
                selection_message,
                selected_title_id: RefCell::new(None),
            }
        })
    }

    fn add_preference_pickers(&self, content: &NSView, mtm: MainThreadMarker) -> PreferencePickers {
        let machine = self.add_machine_pickers(content, mtm);
        let display = self.add_display_pickers(content, mtm);
        let graphics = self.add_graphics_pickers(content, mtm);
        PreferencePickers {
            graphics_stack: graphics.graphics_stack,
            resolution: display.resolution,
            retina_scale: display.retina_scale,
            fullscreen: display.fullscreen,
            resize_policy: display.resize_policy,
            refresh_target: display.refresh_target,
            vm_resources: machine.vm_resources,
            networking: machine.networking,
            audio: machine.audio,
            input: machine.input,
            fex_cache_policy: machine.fex_cache_policy,
            graphics_options: graphics.options,
        }
    }

    fn add_machine_pickers(&self, content: &NSView, mtm: MainThreadMarker) -> MachinePickers {
        MachinePickers {
            vm_resources: self.add_picker(
                content,
                mtm,
                "VM resources",
                636.0,
                &SettingsModel::vm_resource_labels(),
                sel!(selectVmResources:),
            ),
            networking: self.add_picker(
                content,
                mtm,
                "Networking",
                600.0,
                &SettingsModel::enabled_labels(),
                sel!(selectNetworking:),
            ),
            audio: self.add_picker(
                content,
                mtm,
                "Audio",
                564.0,
                &SettingsModel::enabled_labels(),
                sel!(selectAudio:),
            ),
            input: self.add_picker(
                content,
                mtm,
                "Input",
                528.0,
                &SettingsModel::enabled_labels(),
                sel!(selectInput:),
            ),
            fex_cache_policy: self.add_picker(
                content,
                mtm,
                "FEX cache",
                492.0,
                &SettingsModel::fex_cache_policy_labels(),
                sel!(selectFexCachePolicy:),
            ),
        }
    }

    fn add_display_pickers(&self, content: &NSView, mtm: MainThreadMarker) -> DisplayPickers {
        DisplayPickers {
            resolution: self.add_picker(
                content,
                mtm,
                "Guest resolution",
                418.0,
                &SettingsModel::resolution_labels(),
                sel!(selectResolution:),
            ),
            retina_scale: self.add_picker(
                content,
                mtm,
                "Pixel scale",
                382.0,
                &SettingsModel::retina_scale_labels(),
                sel!(selectRetinaScale:),
            ),
            fullscreen: self.add_picker(
                content,
                mtm,
                "Window mode",
                346.0,
                &SettingsModel::fullscreen_labels(),
                sel!(selectFullscreen:),
            ),
            resize_policy: self.add_picker(
                content,
                mtm,
                "Resize behavior",
                310.0,
                &SettingsModel::resize_policy_labels(),
                sel!(selectResizePolicy:),
            ),
            refresh_target: self.add_picker(
                content,
                mtm,
                "Frame-rate target (recorded)",
                274.0,
                &SettingsModel::refresh_target_labels(),
                sel!(selectRefreshTarget:),
            ),
        }
    }

    fn add_graphics_pickers(&self, content: &NSView, mtm: MainThreadMarker) -> GraphicsPickers {
        let graphics_stack = self.add_picker_from_model(
            content,
            mtm,
            "Graphics mode",
            200.0,
            sel!(selectGraphicsStack:),
            SettingsModel::graphics_stack_labels,
        );
        let options = self
            .ivars()
            .model
            .borrow()
            .as_ref()
            .and_then(|model| model.graphics_option_settings().ok())
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, option)| {
                let offset = f64::from(
                    u32::try_from(index).expect("graphics catalogue option count exceeds u32"),
                );
                let picker = self.add_picker(
                    content,
                    mtm,
                    &option.label,
                    164.0 - (offset * 36.0),
                    &option.values,
                    sel!(selectGraphicsOption:),
                );
                // Tags are only a local index into the stable catalogue list;
                // the selected value is still checked by SettingsModel.
                picker.setTag(isize::try_from(index).unwrap_or(isize::MAX));
                if !option.supported {
                    picker.setEnabled(false);
                }
                GraphicsOptionPicker {
                    id: option.id,
                    picker,
                }
            })
            .collect();
        GraphicsPickers {
            graphics_stack,
            options,
        }
    }

    fn add_label(
        content: &NSView,
        mtm: MainThreadMarker,
        text: &str,
        y: f64,
    ) -> Retained<NSTextField> {
        let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        label.setFrame(NSRect::new(NSPoint::new(28.0, y), NSSize::new(620.0, 24.0)));
        content.addSubview(&label);
        label
    }

    fn add_multiline_label(
        content: &NSView,
        mtm: MainThreadMarker,
        text: &str,
        y: f64,
        height: f64,
    ) -> Retained<NSTextField> {
        let label = Self::add_label(content, mtm, text, y);
        label.setFrame(NSRect::new(
            NSPoint::new(28.0, y),
            NSSize::new(664.0, height),
        ));
        label.setUsesSingleLineMode(false);
        label.setMaximumNumberOfLines(0);
        label
    }

    fn add_picker(
        &self,
        content: &NSView,
        mtm: MainThreadMarker,
        label: &str,
        y: f64,
        values: &[impl AsRef<str>],
        action: objc2::runtime::Sel,
    ) -> Retained<NSPopUpButton> {
        Self::add_label(content, mtm, label, y + 2.0);
        let picker = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            NSRect::new(NSPoint::new(280.0, y), NSSize::new(360.0, 28.0)),
            false,
        );
        for value in values {
            picker.addItemWithTitle(&NSString::from_str(value.as_ref()));
        }
        // SAFETY: AppDelegate implements the selector with the standard
        // single-sender action signature and remains retained by NSApplication.
        unsafe {
            picker.setTarget(Some(self));
            picker.setAction(Some(action));
        }
        content.addSubview(&picker);
        picker
    }

    fn add_picker_from_model(
        &self,
        content: &NSView,
        mtm: MainThreadMarker,
        label: &str,
        y: f64,
        action: objc2::runtime::Sel,
        values: impl FnOnce(&SettingsModel) -> Vec<String>,
    ) -> Retained<NSPopUpButton> {
        let labels = self
            .ivars()
            .model
            .borrow()
            .as_ref()
            .map(values)
            .unwrap_or_default();
        self.add_picker(content, mtm, label, y, &labels, action)
    }

    fn add_empty_picker(
        &self,
        content: &NSView,
        mtm: MainThreadMarker,
        label: &str,
        y: f64,
        action: objc2::runtime::Sel,
    ) -> Retained<NSPopUpButton> {
        Self::add_label(content, mtm, label, y + 2.0);
        let picker = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            NSRect::new(NSPoint::new(280.0, y), NSSize::new(412.0, 28.0)),
            false,
        );
        // SAFETY: AppDelegate implements the selector with the standard
        // single-sender action signature and remains retained by NSApplication.
        unsafe {
            picker.setTarget(Some(self));
            picker.setAction(Some(action));
        }
        picker.setEnabled(false);
        content.addSubview(&picker);
        picker
    }

    fn add_button(
        target: &Self,
        content: &NSView,
        mtm: MainThreadMarker,
        title: &str,
        y: f64,
        action: objc2::runtime::Sel,
    ) {
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(target),
                Some(action),
                mtm,
            )
        };
        let x = if matches!(
            title,
            "Shut Down Guest" | "Check VM status" | "Use App Default"
        ) {
            284.0
        } else {
            28.0
        };
        button.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(240.0, 28.0)));
        content.addSubview(&button);
    }

    fn add_button_at(
        target: &Self,
        content: &NSView,
        mtm: MainThreadMarker,
        title: &str,
        x: f64,
        y: f64,
        action: objc2::runtime::Sel,
    ) {
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(target),
                Some(action),
                mtm,
            )
        };
        button.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(220.0, 28.0)));
        content.addSubview(&button);
    }

    fn change(&self, change: impl FnOnce(&mut SettingsModel) -> Result<()>) {
        let result = self
            .ivars()
            .model
            .borrow_mut()
            .as_mut()
            .context("settings model was released")
            .and_then(|model| {
                change(model)?;
                model.save()
            });
        match result {
            Ok(()) => self.refresh("Saved. Restart the VM before this takes effect."),
            Err(error) => self.refresh(&format!("Could not save: {error:#}")),
        }
    }

    fn change_selected(
        &self,
        picker: impl FnOnce(&SettingsViews) -> &NSPopUpButton,
        change: impl FnOnce(&mut SettingsModel, usize) -> Result<()>,
    ) {
        let result = self
            .ivars()
            .settings_views
            .get()
            .context("preferences view was released")
            .and_then(|views| {
                usize::try_from(picker(views).indexOfSelectedItem())
                    .context("no value was selected")
            });
        match result {
            Ok(index) => self.change(|model| change(model, index)),
            Err(error) => self.refresh(&format!("Could not select preference: {error:#}")),
        }
    }

    fn refresh(&self, message: &str) {
        self.refresh_home(message);
        let Some(views) = self.ivars().settings_views.get() else {
            return;
        };
        let result = self
            .ivars()
            .model
            .borrow()
            .as_ref()
            .context("settings model was released")
            .and_then(|model| {
                Ok((
                    model.vm_summary(),
                    model.display_summary(),
                    model.graphics_summary()?,
                ))
            });
        match result {
            Ok((vm, display, graphics)) => {
                views
                    .vm
                    .setStringValue(&NSString::from_str(&format!("Virtual machine: {vm}")));
                views
                    .display
                    .setStringValue(&NSString::from_str(&format!("Display: {display}")));
                views
                    .graphics
                    .setStringValue(&NSString::from_str(&format!("Graphics: {graphics}")));
                views
                    .library
                    .setStringValue(&NSString::from_str(&steam_library_summary(
                        self.ivars().controller.borrow().steam_library(),
                    )));
                self.refresh_library();
                if let Some(model) = self.ivars().model.borrow().as_ref()
                    && let Ok(index) = model.selected_graphics_stack_index()
                {
                    Self::select_picker(&views.preferences.graphics_stack, index);
                    Self::select_picker(
                        &views.preferences.resolution,
                        model.selected_resolution_index(),
                    );
                    Self::select_picker(
                        &views.preferences.retina_scale,
                        model.selected_retina_scale_index(),
                    );
                    Self::select_picker(
                        &views.preferences.fullscreen,
                        model.selected_fullscreen_index(),
                    );
                    Self::select_picker(
                        &views.preferences.resize_policy,
                        model.selected_resize_policy_index(),
                    );
                    Self::select_picker(
                        &views.preferences.refresh_target,
                        model.selected_refresh_target_index(),
                    );
                    Self::select_picker(
                        &views.preferences.vm_resources,
                        model.selected_vm_resource_index(),
                    );
                    Self::select_picker(
                        &views.preferences.networking,
                        model.selected_networking_index(),
                    );
                    Self::select_picker(&views.preferences.audio, model.selected_audio_index());
                    Self::select_picker(&views.preferences.input, model.selected_input_index());
                    Self::select_picker(
                        &views.preferences.fex_cache_policy,
                        model.selected_fex_cache_policy_index(),
                    );
                    if let Ok(options) = model.graphics_option_settings() {
                        for (picker, option) in
                            views.preferences.graphics_options.iter().zip(options)
                        {
                            picker.picker.setEnabled(option.supported);
                            Self::select_picker(&picker.picker, option.selected_index);
                        }
                    }
                }
                views.message.setStringValue(&NSString::from_str(message));
            }
            Err(error) => views
                .message
                .setStringValue(&NSString::from_str(&format!("Settings error: {error:#}"))),
        }
    }

    fn refresh_home(&self, message: &str) {
        let Some(views) = self.ivars().home_views.get() else {
            return;
        };
        let result = self
            .ivars()
            .model
            .borrow()
            .as_ref()
            .context("settings model was released")
            .and_then(|model| {
                Ok((
                    model.vm_summary(),
                    model.display_summary(),
                    model.graphics_summary()?,
                    model.preferences().display.clone(),
                ))
            });
        match result {
            Ok((vm, display, graphics, display_preferences)) => {
                views.presentation.update_display(&display_preferences);
                views.state.setStringValue(&NSString::from_str(message));
                views
                    .vm
                    .setStringValue(&NSString::from_str(&format!("Virtual machine: {vm}")));
                views
                    .display
                    .setStringValue(&NSString::from_str(&format!("Display: {display}")));
                views
                    .graphics
                    .setStringValue(&NSString::from_str(&format!("Graphics: {graphics}")));
                views
                    .library
                    .setStringValue(&NSString::from_str(&steam_library_summary(
                        self.ivars().controller.borrow().steam_library(),
                    )));
            }
            Err(error) => views
                .state
                .setStringValue(&NSString::from_str(&format!("Asterion error: {error:#}"))),
        }
    }

    fn select_picker(picker: &NSPopUpButton, index: usize) {
        if let Ok(index) = isize::try_from(index) {
            picker.selectItemAtIndex(index);
        }
    }

    fn refresh_library(&self) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        let snapshot = self.library_snapshot();
        match snapshot {
            Ok(snapshot) => {
                let presentation = LibraryPresentation::from_snapshot(&snapshot);
                views
                    .summary
                    .setStringValue(&NSString::from_str(&presentation.summary));
                views
                    .graphics_stacks
                    .setStringValue(&NSString::from_str(&display_lines(
                        &presentation.graphics_stacks,
                        "No graphics report yet.",
                    )));
                views
                    .titles
                    .setStringValue(&NSString::from_str(&display_lines(
                        &presentation.titles,
                        "No installed Steam titles reported yet.",
                    )));
                self.refresh_library_selection(&snapshot);
            }
            Err(error) => {
                views.summary.setStringValue(&NSString::from_str(&format!(
                    "Could not read the library: {error:#}"
                )));
                views
                    .graphics_stacks
                    .setStringValue(&NSString::from_str(""));
                views.titles.setStringValue(&NSString::from_str(""));
                views.title_picker.removeAllItems();
                views.title_picker.setEnabled(false);
                views.stack_picker.removeAllItems();
                views.stack_picker.setEnabled(false);
            }
        }
    }

    fn library_model(&self) -> Result<LibraryModel> {
        LibraryModel::open(
            self.ivars().application_support.clone(),
            &self.ivars().resources.graphics_catalogue(),
        )
    }

    fn library_snapshot(&self) -> Result<LibrarySnapshot> {
        let model = self.library_model()?;
        let controller = self.ivars().controller.borrow();
        model.snapshot_with_capabilities(controller.steam_library(), controller.capabilities())
    }

    fn selected_library_title_id(
        &self,
        report: &asterion_app::library_model::LibraryReport,
    ) -> Result<String> {
        let views = self
            .ivars()
            .library_views
            .get()
            .context("library window is not open")?;
        views
            .selected_title_id
            .borrow()
            .as_ref()
            .filter(|id| report.titles.iter().any(|title| &title.title_id == *id))
            .cloned()
            .or_else(|| report.titles.first().map(|title| title.title_id.clone()))
            .context("the guest has no installed Steam titles")
    }

    fn refresh_library_selection(&self, snapshot: &LibrarySnapshot) {
        let Some(views) = self.ivars().library_views.get() else {
            return;
        };
        let LibrarySnapshot::Reported(report) = snapshot else {
            views.title_picker.removeAllItems();
            views.title_picker.setEnabled(false);
            views.stack_picker.removeAllItems();
            views.stack_picker.setEnabled(false);
            return;
        };
        let selected_title_id = self.selected_library_title_id(report).ok();
        views
            .selected_title_id
            .borrow_mut()
            .clone_from(&selected_title_id);
        views.title_picker.removeAllItems();
        for title in &report.titles {
            views
                .title_picker
                .addItemWithTitle(&NSString::from_str(&title.display_name));
        }
        let selected_title_index = selected_title_id
            .as_ref()
            .and_then(|id| report.titles.iter().position(|title| &title.title_id == id));
        if let Some(index) = selected_title_index {
            Self::select_picker(&views.title_picker, index);
        }
        views.title_picker.setEnabled(!report.titles.is_empty());

        views.stack_picker.removeAllItems();
        let selectable_stacks = report
            .graphics_stacks
            .iter()
            .filter(|stack| stack.selectable)
            .collect::<Vec<_>>();
        for stack in &selectable_stacks {
            views
                .stack_picker
                .addItemWithTitle(&NSString::from_str(&stack.label));
        }
        if let Some(selected_title_id) = selected_title_id
            && let Some(title) = report
                .titles
                .iter()
                .find(|title| title.title_id == selected_title_id)
            && let Some(index) = selectable_stacks
                .iter()
                .position(|stack| stack.id == title.graphics.stack)
        {
            Self::select_picker(&views.stack_picker, index);
        }
        views
            .stack_picker
            .setEnabled(!report.titles.is_empty() && !selectable_stacks.is_empty());
    }

    fn set_library_message(&self, message: &str) {
        if let Some(views) = self.ivars().library_views.get() {
            views
                .selection_message
                .setStringValue(&NSString::from_str(message));
        }
    }
}

fn display_lines(lines: &[String], empty: &str) -> String {
    if lines.is_empty() {
        empty.to_owned()
    } else {
        lines.join("\n")
    }
}

fn steam_library_summary(report: Option<&asterion_core::SteamLibraryReport>) -> String {
    let Some(report) = report else {
        return "Library: not reported by the guest yet.".to_owned();
    };
    match &report.client {
        asterion_core::SteamClientEvidence::NotInstalled => {
            "Library: the guest did not find the native Steam client.".to_owned()
        }
        asterion_core::SteamClientEvidence::Staged => {
            "Library: native Steam is staged in the image; open Steam in the guest to initialize it for asterion.".to_owned()
        }
        asterion_core::SteamClientEvidence::Installed {
            recorded_account_count,
        } => format!(
            "Library: {} installed title(s), {} · {} local account record(s); live sign-in is unverified.",
            report.titles.len(),
            byte_count_label(report.installed_bytes),
            recorded_account_count,
        ),
    }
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

pub fn run() -> Result<()> {
    let support = application_support_root()?;
    let executable = std::env::current_exe().context("could not locate Asterion executable")?;
    let resources = BundleResources::from_executable(&executable)?;
    let model = SettingsModel::open(support.clone(), &resources.graphics_catalogue())?;
    let disks = DiskStore::new(support.clone())?;
    let mtm = MainThreadMarker::new().context("Asterion Settings must start on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    let delegate = AppDelegate::new(mtm, model, resources, disks, support);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
    Ok(())
}

fn application_support_root() -> Result<PathBuf> {
    if let Some(root) = application_support_root_argument(std::env::args_os().skip(1))? {
        return Ok(root);
    }
    if let Some(root) = application_support_root_in_bundle()? {
        return Ok(root);
    }
    let home = std::env::var_os("HOME").context("HOME is required for Application Support")?;
    Ok(default_application_support(Path::new(&home)))
}

/// A signed, bundle-local automation root. The production Info.plist omits
/// this key; `build-macos-app` adds it only to deliberately isolated test
/// bundles. Unlike a process environment or argv, it remains available when
/// `LaunchServices` starts the bundle on the app's behalf.
fn application_support_root_in_bundle() -> Result<Option<PathBuf>> {
    let key = NSString::from_str("AsterionTestApplicationSupportRoot");
    let Some(value) = NSBundle::mainBundle().objectForInfoDictionaryKey(&key) else {
        return Ok(None);
    };
    let root = value
        .downcast_ref::<NSString>()
        .context("AsterionTestApplicationSupportRoot in the app bundle must be a string")?;
    Ok(Some(validated_application_support_root(
        PathBuf::from(root.to_string()),
        "AsterionTestApplicationSupportRoot in the app bundle",
    )?))
}

/// A deliberately explicit automation hook. macOS may sanitize the environment
/// of an app-bundle launch, so tests must not rely on an environment override
/// that silently falls back to a person's real Application Support directory.
/// This is not a Preferences option and has no effect for normal Finder/Dock
/// launches, which pass no command-line arguments.
fn application_support_root_argument<I>(arguments: I) -> Result<Option<PathBuf>>
where
    I: IntoIterator<Item = OsString>,
{
    let mut arguments = arguments.into_iter();
    let Some(flag) = arguments.next() else {
        return Ok(None);
    };
    if flag != "--application-support-root" {
        anyhow::bail!(
            "unrecognized Asterion launch argument: {}",
            flag.to_string_lossy()
        );
    }
    let root = arguments
        .next()
        .context("--application-support-root requires an absolute path")?;
    if let Some(extra) = arguments.next() {
        anyhow::bail!(
            "--application-support-root accepts exactly one path; unexpected argument: {}",
            extra.to_string_lossy()
        );
    }
    Ok(Some(validated_application_support_root(
        PathBuf::from(root),
        "--application-support-root",
    )?))
}

fn validated_application_support_root(root: PathBuf, source: &str) -> Result<PathBuf> {
    if !root.is_absolute() {
        anyhow::bail!("{source} must be an absolute path, not {}", root.display());
    }
    Ok(root)
}

#[cfg(test)]
mod application_support_root_tests {
    use super::application_support_root_argument;
    use std::{ffi::OsString, path::PathBuf};

    #[test]
    fn accepts_one_absolute_automation_root() {
        assert_eq!(
            application_support_root_argument([
                OsString::from("--application-support-root"),
                OsString::from("/tmp/asterion-test"),
            ])
            .unwrap(),
            Some(PathBuf::from("/tmp/asterion-test"))
        );
    }

    #[test]
    fn rejects_non_absolute_or_ambiguous_automation_roots() {
        let relative = application_support_root_argument([
            OsString::from("--application-support-root"),
            OsString::from("tmp/asterion-test"),
        ])
        .unwrap_err();
        assert!(relative.to_string().contains("absolute path"));

        let extra = application_support_root_argument([
            OsString::from("--application-support-root"),
            OsString::from("/tmp/asterion-test"),
            OsString::from("extra"),
        ])
        .unwrap_err();
        assert!(extra.to_string().contains("exactly one path"));
    }
}
