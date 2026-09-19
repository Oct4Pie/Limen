#![allow(unsafe_code)]

use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};

use anyhow::{Context, Result, bail};
use block2::RcBlock;
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLOrigin, MTLPixelFormat, MTLRegion,
    MTLSize, MTLTexture, MTLTextureDescriptor,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use crate::virtio::{
    CpuFrame, FrameSink, HostInputEvent, MetalFrame, PresentationPath, PresentationReceipt,
    PresentationRectangle,
};

pub(crate) struct MetalWindowSink {
    application: Retained<NSApplication>,
    window: Retained<NSWindow>,
    layer: Retained<CAMetalLayer>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    epoch: Instant,
    frame_count: u64,
    presented: Arc<Mutex<VecDeque<PresentedTiming>>>,
}

static TRACE_PRESENTATION: OnceLock<bool> = OnceLock::new();

#[derive(Debug, Clone, Copy)]
struct PresentedTiming {
    frame_number: u64,
    flush_to_present_callback_us: u128,
    drawable_presented_time_seconds: f64,
    drawable_id: usize,
    path: &'static str,
}

impl MetalWindowSink {
    pub(crate) fn create() -> Result<Box<dyn FrameSink>> {
        let main_thread =
            MainThreadMarker::new().context("display must be created on the main thread")?;
        let application = NSApplication::sharedApplication(main_thread);
        application.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        application.finishLaunching();

        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1280.0, 720.0));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        // SAFETY: The window is initialized on AppKit's main thread with a
        // finite content rectangle and standard style/backing values.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(main_thread),
                rect,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("Asterion"));
        window.setAcceptsMouseMovedEvents(true);
        window.center();

        let view = NSView::initWithFrame(NSView::alloc(main_thread), rect);
        view.setWantsLayer(true);
        let layer = CAMetalLayer::new();
        let device = MTLCreateSystemDefaultDevice().context("Metal has no default device")?;
        let queue = device
            .newCommandQueue()
            .context("Metal could not create a command queue")?;
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        let maximum_drawable_count = std::env::var("ASTERION_MAX_DRAWABLES")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|count| matches!(count, 2 | 3))
            .unwrap_or(3);
        layer.setMaximumDrawableCount(maximum_drawable_count);
        eprintln!("Metal presentation drawable count: {maximum_drawable_count}");
        layer.setDrawableSize(CGSize::new(1280.0, 720.0));
        layer.setFrame(rect);
        view.setLayer(Some(layer.as_super()));
        window.setContentView(Some(&view));
        window.makeKeyAndOrderFront(None);
        application.activate();

        Ok(Box::new(Self {
            application,
            window,
            layer,
            device,
            queue,
            epoch: Instant::now(),
            frame_count: 0,
            presented: Arc::new(Mutex::new(VecDeque::new())),
        }))
    }

    fn draw_texture(
        &mut self,
        texture: &ProtocolObject<dyn MTLTexture>,
        source: PresentationRectangle,
        flush_received_at: Instant,
        path: &'static str,
    ) -> Result<PresentationReceipt> {
        if source.width == 0 || source.height == 0 {
            bail!("cannot present an empty Metal region");
        }
        let drawable = self
            .layer
            .nextDrawable()
            .context("CAMetalLayer has no drawable available")?;
        self.layer.as_super().setHidden(false);
        let destination = drawable.texture();
        let command_buffer = self
            .queue
            .commandBuffer()
            .context("Metal could not create a command buffer")?;
        let encoder = command_buffer
            .blitCommandEncoder()
            .context("Metal could not create a blit encoder")?;
        // SAFETY: The source rectangle is validated by virtio-gpu, both
        // textures stay retained through command-buffer submission, and the
        // destination layer is sized to the scanout.
        unsafe {
            encoder.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                texture,
                0,
                0,
                MTLOrigin {
                    x: source.x as usize,
                    y: source.y as usize,
                    z: 0,
                },
                MTLSize {
                    width: source.width as usize,
                    height: source.height as usize,
                    depth: 1,
                },
                &destination,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
            );
        }
        encoder.endEncoding();
        let metal_drawable: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
        let frame_number = self.frame_count.saturating_add(1);
        let presented = Arc::clone(&self.presented);
        let block = RcBlock::new(move |drawable: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            let callback_at = Instant::now();
            // SAFETY: Metal supplies the callback argument and retains the
            // drawable for the duration of the callback.
            let drawable = unsafe { drawable.as_ref() };
            let presented_time = drawable.presentedTime();
            if let Ok(mut timings) = presented.lock() {
                timings.push_back(PresentedTiming {
                    frame_number,
                    flush_to_present_callback_us: callback_at
                        .duration_since(flush_received_at)
                        .as_micros(),
                    drawable_presented_time_seconds: presented_time,
                    drawable_id: drawable.drawableID(),
                    path,
                });
            }
        });
        // SAFETY: `block` has the exact handler signature required by Metal;
        // Metal copies it and calls it after the drawable is presented.
        unsafe { metal_drawable.addPresentedHandler(RcBlock::as_ptr(&block)) };
        command_buffer.presentDrawable(metal_drawable);
        command_buffer.commit();
        self.frame_count = frame_number;
        Ok(PresentationReceipt {
            frame_number: self.frame_count,
            enqueued_after: self.epoch.elapsed(),
        })
    }

    fn configure_drawable(&self, width: u32, height: u32, pixel_format: MTLPixelFormat) {
        let size = CGSize::new(f64::from(width), f64::from(height));
        if self.layer.pixelFormat() != pixel_format {
            self.layer.setPixelFormat(pixel_format);
        }
        if self.layer.drawableSize() != size {
            self.layer.setDrawableSize(size);
        }
    }
}

impl FrameSink for MetalWindowSink {
    fn present_cpu(&mut self, frame: CpuFrame<'_>) -> Result<PresentationReceipt> {
        let pixel_format = metal_pixel_format(frame.format)?;
        self.configure_drawable(frame.source.width, frame.source.height, pixel_format);
        // SAFETY: Dimensions and format were validated by virtio-gpu and the
        // returned descriptor is used with those same values.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                pixel_format,
                frame.width as usize,
                frame.height as usize,
                false,
            )
        };
        let texture = self
            .device
            .newTextureWithDescriptor(&descriptor)
            .context("Metal could not allocate the CPU scanout texture")?;
        let bytes = NonNull::new(frame.pixels.as_ptr().cast_mut().cast::<c_void>())
            .context("CPU frame has a null pixel pointer")?;
        // SAFETY: `pixels` covers width * height * four bytes and remains live
        // until replaceRegion has copied it into the texture.
        unsafe {
            texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: frame.width as usize,
                        height: frame.height as usize,
                        depth: 1,
                    },
                },
                0,
                bytes,
                frame.stride,
            );
        }
        let path = match frame.path {
            PresentationPath::TwoDimensional => "2d",
            PresentationPath::GuestBlob => "guest-blob",
        };
        self.draw_texture(&texture, frame.source, frame.flush_received_at, path)
    }

    fn present_metal(&mut self, frame: MetalFrame) -> Result<PresentationReceipt> {
        if frame.texture.is_null() {
            bail!("renderer returned a null Metal scanout texture");
        }
        // SAFETY: virglrenderer guarantees a live retained id<MTLTexture> for
        // the lifetime of the enclosing scanout handle.
        let texture = unsafe { &*frame.texture.cast::<ProtocolObject<dyn MTLTexture>>() };
        let pixel_format = texture.pixelFormat();
        self.configure_drawable(frame.source.width, frame.source.height, pixel_format);
        self.draw_texture(
            texture,
            frame.source,
            frame.flush_received_at,
            "native-metal",
        )
    }

    fn clear(&mut self) -> Result<()> {
        self.layer.as_super().setHidden(true);
        Ok(())
    }

    fn pump_events(&mut self, input: &mut VecDeque<HostInputEvent>) -> Result<bool> {
        let expiration = NSDate::dateWithTimeIntervalSinceNow(0.0);
        // SAFETY: Foundation exposes this immutable process-lifetime run-loop
        // mode as an extern static reference.
        let run_loop_mode = unsafe { NSDefaultRunLoopMode };
        while let Some(event) = self
            .application
            .nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&expiration),
                run_loop_mode,
                true,
            )
        {
            if event.windowNumber() == self.window.windowNumber() {
                translate_input_event(&event, input);
            }
            self.application.sendEvent(&event);
        }
        self.application.updateWindows();
        if let Some(content_view) = self.window.contentView() {
            self.layer.setFrame(content_view.bounds());
        }
        let trace_presentation = *TRACE_PRESENTATION
            .get_or_init(|| std::env::var_os("ASTERION_PRESENTATION_TRACE").is_some());
        if let Ok(mut timings) = self.presented.lock() {
            while let Some(timing) = timings.pop_front() {
                if trace_presentation || timing.frame_number == 1 {
                    eprintln!(
                        "presentation completed: path={}, frame={}, drawable={}, flush_to_present_callback_us={}, drawable_presented_time_seconds={:.9}",
                        timing.path,
                        timing.frame_number,
                        timing.drawable_id,
                        timing.flush_to_present_callback_us,
                        timing.drawable_presented_time_seconds,
                    );
                }
            }
        }
        Ok(self.window.isVisible())
    }
}

fn translate_input_event(event: &NSEvent, output: &mut VecDeque<HostInputEvent>) {
    let event_type = event.r#type();
    if event_type == NSEventType::KeyDown || event_type == NSEventType::KeyUp {
        if let Some(code) = mac_key_to_linux(event.keyCode()) {
            let value = if event_type == NSEventType::KeyUp {
                0
            } else if event.isARepeat() {
                2
            } else {
                1
            };
            output.push_back(HostInputEvent::Key { code, value });
        }
        return;
    }

    if event_type == NSEventType::FlagsChanged {
        if let Some((code, mask)) = mac_modifier_to_linux(event.keyCode()) {
            output.push_back(HostInputEvent::Key {
                code,
                value: i32::from(event.modifierFlags().contains(mask)),
            });
        }
        return;
    }

    if matches!(
        event_type,
        NSEventType::MouseMoved
            | NSEventType::LeftMouseDragged
            | NSEventType::RightMouseDragged
            | NSEventType::OtherMouseDragged
    ) {
        let dx = quantize_relative(event.deltaX());
        // AppKit window coordinates grow upward; Linux REL_Y grows downward.
        let dy = quantize_relative(-event.deltaY());
        if dx != 0 || dy != 0 {
            output.push_back(HostInputEvent::PointerMotion { dx, dy });
        }
        return;
    }

    let button = match event_type {
        NSEventType::LeftMouseDown | NSEventType::LeftMouseUp => Some(0),
        NSEventType::RightMouseDown | NSEventType::RightMouseUp => Some(1),
        NSEventType::OtherMouseDown | NSEventType::OtherMouseUp => {
            u8::try_from(event.buttonNumber()).ok()
        }
        _ => None,
    };
    if let Some(button) = button {
        let pressed = matches!(
            event_type,
            NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown
        );
        output.push_back(HostInputEvent::PointerButton { button, pressed });
        return;
    }

    if event_type == NSEventType::ScrollWheel {
        let value = quantize_relative(event.scrollingDeltaY());
        if value != 0 {
            output.push_back(HostInputEvent::PointerWheel { value });
        }
    }
}

fn mac_modifier_to_linux(key_code: u16) -> Option<(u16, NSEventModifierFlags)> {
    match key_code {
        54 => Some((126, NSEventModifierFlags::Command)),
        55 => Some((125, NSEventModifierFlags::Command)),
        56 => Some((42, NSEventModifierFlags::Shift)),
        57 => Some((58, NSEventModifierFlags::CapsLock)),
        58 => Some((56, NSEventModifierFlags::Option)),
        59 => Some((29, NSEventModifierFlags::Control)),
        60 => Some((54, NSEventModifierFlags::Shift)),
        61 => Some((100, NSEventModifierFlags::Option)),
        62 => Some((97, NSEventModifierFlags::Control)),
        _ => None,
    }
}

fn mac_key_to_linux(key_code: u16) -> Option<u16> {
    Some(match key_code {
        0 => 30,    // A
        1 => 31,    // S
        2 => 32,    // D
        3 => 33,    // F
        4 => 35,    // H
        5 => 34,    // G
        6 => 44,    // Z
        7 => 45,    // X
        8 => 46,    // C
        9 => 47,    // V
        11 => 48,   // B
        12 => 16,   // Q
        13 => 17,   // W
        14 => 18,   // E
        15 => 19,   // R
        16 => 21,   // Y
        17 => 20,   // T
        18 => 2,    // 1
        19 => 3,    // 2
        20 => 4,    // 3
        21 => 5,    // 4
        22 => 7,    // 6
        23 => 6,    // 5
        24 => 13,   // =
        25 => 10,   // 9
        26 => 8,    // 7
        27 => 12,   // -
        28 => 9,    // 8
        29 => 11,   // 0
        30 => 27,   // ]
        31 => 24,   // O
        32 => 22,   // U
        33 => 26,   // [
        34 => 23,   // I
        35 => 25,   // P
        36 => 28,   // Return
        37 => 38,   // L
        38 => 36,   // J
        39 => 40,   // '
        40 => 37,   // K
        41 => 39,   // ;
        42 => 43,   // backslash
        43 => 51,   // ,
        44 => 53,   // /
        45 => 49,   // N
        46 => 50,   // M
        47 => 52,   // .
        48 => 15,   // Tab
        49 => 57,   // Space
        50 => 41,   // grave
        51 => 14,   // Backspace
        53 => 1,    // Escape
        65 => 83,   // keypad .
        67 => 55,   // keypad *
        69 => 78,   // keypad +
        75 => 98,   // keypad /
        76 => 96,   // keypad Enter
        78 => 74,   // keypad -
        81 => 117,  // keypad =
        82 => 82,   // keypad 0
        83 => 79,   // keypad 1
        84 => 80,   // keypad 2
        85 => 81,   // keypad 3
        86 => 75,   // keypad 4
        87 => 76,   // keypad 5
        88 => 77,   // keypad 6
        89 => 71,   // keypad 7
        91 => 72,   // keypad 8
        92 => 73,   // keypad 9
        96 => 63,   // F5
        97 => 64,   // F6
        98 => 65,   // F7
        99 => 61,   // F3
        100 => 66,  // F8
        101 => 67,  // F9
        103 => 87,  // F11
        109 => 68,  // F10
        111 => 88,  // F12
        114 => 110, // Insert/Help
        115 => 102, // Home
        116 => 104, // Page Up
        117 => 111, // Forward Delete
        118 => 62,  // F4
        119 => 107, // End
        120 => 60,  // F2
        121 => 109, // Page Down
        122 => 59,  // F1
        123 => 105, // Left
        124 => 106, // Right
        125 => 108, // Down
        126 => 103, // Up
        _ => return None,
    })
}

#[allow(clippy::cast_possible_truncation)]
fn quantize_relative(value: f64) -> i32 {
    if !value.is_finite() || value == 0.0 {
        return 0;
    }
    let rounded = value.round();
    let nonzero = if rounded == 0.0 {
        value.signum()
    } else {
        rounded
    };
    nonzero.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i32
}

fn metal_pixel_format(format: u32) -> Result<MTLPixelFormat> {
    match format {
        1..=4 => Ok(MTLPixelFormat::BGRA8Unorm),
        67 | 68 | 121 | 134 => Ok(MTLPixelFormat::RGBA8Unorm),
        _ => bail!("virtio-gpu format {format} has no Metal presentation mapping"),
    }
}
