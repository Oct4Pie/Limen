//! Offscreen fake-guest check for two independent native presentation targets.

use anyhow::{Context, Result, ensure};
use limen_xpc::{FrameDescription, PixelFormat, PresentationSurface};
use objc2::{ClassType, MainThreadOnly, rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
use objc2_core_foundation::CGSize;
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSString};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLDrawable, MTLPixelFormat, MTLTexture,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use super::{encode_drawable_copy, wrap_surface_texture};

struct WindowTarget {
    window: Retained<NSWindow>,
    layer: Retained<CAMetalLayer>,
}

impl WindowTarget {
    fn new(
        mtm: MainThreadMarker,
        device: &ProtocolObject<dyn MTLDevice>,
        title: &str,
        size: CGSize,
    ) -> Result<Self> {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, size),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));

        let layer = CAMetalLayer::new();
        layer.setDevice(Some(device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(false);
        layer.setDrawableSize(size);
        let view = window
            .contentView()
            .context("native window has no content view")?;
        view.setWantsLayer(true);
        view.setLayer(Some(layer.as_super()));
        Ok(Self { window, layer })
    }

    fn copy(
        &self,
        device: &ProtocolObject<dyn MTLDevice>,
        queue: &ProtocolObject<dyn MTLCommandQueue>,
        size: [u32; 2],
    ) -> Result<()> {
        let [width, height] = size;
        let surface = PresentationSurface::new_bgra(width, height).map_err(anyhow::Error::msg)?;
        let source = wrap_surface_texture(device, &surface)?;
        let drawable = self
            .layer
            .nextDrawable()
            .context("native window has no Metal drawable")?;
        let destination = drawable.texture();
        ensure!(destination.width() == width as usize && destination.height() == height as usize);
        let buffer = queue
            .commandBuffer()
            .context("create native Metal command buffer")?;
        encode_drawable_copy(
            None,
            &buffer,
            &source,
            &destination,
            &FrameDescription {
                width,
                height,
                source_x: 0,
                source_y: 0,
                source_width: width,
                source_height: height,
                guest_size: None,
                pixel_format: PixelFormat::Bgra8Unorm,
            },
        )?;
        buffer.presentDrawable(ProtocolObject::<dyn MTLDrawable>::from_ref(&*drawable));
        buffer.commit();
        buffer.waitUntilCompleted();
        ensure!(buffer.status() == MTLCommandBufferStatus::Completed);
        ensure!(!self.window.isVisible() && !self.window.isKeyWindow());
        Ok(())
    }
}

pub(crate) fn check() -> Result<()> {
    let mtm = MainThreadMarker::new().context("native window check requires the main thread")?;
    let _ = NSApplication::sharedApplication(mtm);
    let device = MTLCreateSystemDefaultDevice().context("Metal has no default device")?;
    let queue = device
        .newCommandQueue()
        .context("create native presentation queue")?;
    let first = WindowTarget::new(mtm, &device, "Fake guest window", CGSize::new(96.0, 64.0))?;
    let second = WindowTarget::new(mtm, &device, "Fake guest window", CGSize::new(128.0, 80.0))?;
    first.copy(&device, &queue, [96, 64])?;
    second.copy(&device, &queue, [128, 80])?;
    println!("2 offscreen AppKit windows, 2 IOSurface-to-drawable Metal copies completed");
    Ok(())
}
