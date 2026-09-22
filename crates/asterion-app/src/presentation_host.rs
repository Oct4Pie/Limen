//! The app-owned Metal layer that will receive guest scanout frames.
//!
//! The VMM does not borrow this view or any raw Metal object. A later XPC
//! bridge imports only app-provisioned `IOSurface` capabilities and presents
//! those frames here, preserving the child-VMM isolation boundary.

use anyhow::{Context, Result};
use asterion_core::DisplayPreferences;
use objc2::{ClassType, MainThreadOnly, rc::Retained};
use objc2_app_kit::NSView;
use objc2_core_foundation::CGSize;
use objc2_foundation::{MainThreadMarker, NSRect};
use objc2_metal::{MTLCreateSystemDefaultDevice, MTLPixelFormat};
use objc2_quartz_core::CAMetalLayer;

/// A real `CAMetalLayer` owned by Home, sized from typed display preferences.
pub(crate) struct HomePresentationHost {
    view: Retained<NSView>,
    layer: Retained<CAMetalLayer>,
}

impl HomePresentationHost {
    /// Create Home's dedicated presentation surface without starting a VM.
    ///
    /// # Errors
    ///
    /// Returns an error when no default Metal device is available or the
    /// display preferences are invalid.
    pub(crate) fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        display: &DisplayPreferences,
    ) -> Result<Self> {
        display.validate()?;
        let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
        view.setWantsLayer(true);
        let layer = CAMetalLayer::new();
        let device = MTLCreateSystemDefaultDevice().context("Metal has no default device")?;
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // The app consumes scanout through a blit, so its future drawables
        // cannot be framebuffer-only.
        layer.setFramebufferOnly(false);
        layer.setMaximumDrawableCount(3);
        view.setLayer(Some(layer.as_super()));
        let host = Self { view, layer };
        host.update_display(display);
        Ok(host)
    }

    #[must_use]
    pub(crate) fn view(&self) -> &NSView {
        &self.view
    }

    /// Refresh the drawable geometry after Settings changes a future launch.
    pub(crate) fn update_display(&self, display: &DisplayPreferences) {
        self.layer.setContentsScale(match display.retina_scale {
            asterion_core::RetinaScale::Standard => 1.0,
            asterion_core::RetinaScale::Retina => 2.0,
        });
        self.layer.setDrawableSize(CGSize::new(
            f64::from(display.width),
            f64::from(display.height),
        ));
    }
}
