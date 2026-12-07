#![allow(unsafe_code)]

//! Copies guest app-window captures into Home's per-window `IOSurface` pools.
//!
//! Home owns each stream's binding and slots (`limen_xpc::app_windows`). This
//! side caches them per generation, copies a capture into a slot Home has
//! released and that no copy is writing, and reports the frame once the GPU
//! finished reading guest memory.

use std::{
    collections::BTreeMap,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use block2::RcBlock;
use limen_xpc::{PresentationClient, app_windows::next_window_slot};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLDevice, MTLOrigin, MTLSize, MTLTexture,
};

use crate::virtio::{AppWindowFrame, AppWindowLayout, SourceReadCompletion};

/// How often a stream with no free slot may ask Home again.
const STATE_REFRESH: Duration = Duration::from_millis(4);
/// How often a frame naming resources the cached stream lacks asks Home.
const RESTART_CHECK: Duration = Duration::from_millis(250);

struct WindowSlot {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    _surface: limen_xpc::PresentationSurface,
}

struct Stream {
    generation: u32,
    layout: AppWindowLayout,
    resources: Vec<u32>,
    slots: Vec<WindowSlot>,
    free: Arc<AtomicU32>,
    writing: Arc<AtomicU32>,
    last_slot: u8,
    refreshed: Instant,
}

#[derive(Default)]
pub(crate) struct AppWindowCopies {
    streams: BTreeMap<u32, Stream>,
    frames: u64,
    dropped: u64,
}

impl AppWindowCopies {
    /// Home's layout for `resource`, fetching a new generation when the guest
    /// moved past the cached one.
    pub(crate) fn layout(
        &mut self,
        client: &PresentationClient,
        device: &ProtocolObject<dyn MTLDevice>,
        stream: u32,
        generation: u32,
        resource: u32,
    ) -> Option<AppWindowLayout> {
        // A stream key used again starts over at its first generation with
        // new resources and new Home surfaces.
        if let Some(entry) = self.streams.get_mut(&stream)
            && entry.generation == generation
            && !entry.resources.contains(&resource)
            && entry.refreshed.elapsed() >= RESTART_CHECK
        {
            entry.refreshed = Instant::now();
            if let Ok(Some(state)) = client.window_stream(stream)
                && state.binding.resources.contains(&resource)
            {
                self.streams.remove(&stream);
            }
        }
        let cached = self.streams.get(&stream);
        if cached.is_none_or(|entry| entry.generation != generation) {
            self.reload(client, device, stream);
        }
        let entry = self.streams.get(&stream)?;
        (entry.generation == generation && entry.resources.contains(&resource))
            .then_some(entry.layout)
    }

    fn reload(
        &mut self,
        client: &PresentationClient,
        device: &ProtocolObject<dyn MTLDevice>,
        stream: u32,
    ) {
        let state = match client.window_stream(stream) {
            Ok(Some(state)) => state,
            Ok(None) => {
                self.streams.remove(&stream);
                return;
            }
            Err(error) => {
                eprintln!("app window {stream}: Home did not describe the stream: {error}");
                return;
            }
        };
        let binding = state.binding;
        if self
            .streams
            .get(&stream)
            .is_some_and(|entry| entry.generation == binding.generation)
        {
            return;
        }
        let mut slots = Vec::new();
        for slot in 0..state.slots {
            let surface = match client.acquire_window_surface(stream, binding.generation, slot) {
                Ok(surface) => surface,
                Err(error) => {
                    eprintln!("app window {stream}: no surface for slot {slot}: {error}");
                    self.streams.remove(&stream);
                    return;
                }
            };
            if surface.width() < binding.width || surface.height() < binding.height {
                eprintln!(
                    "app window {stream}: slot {slot} is {}x{}, smaller than {}x{}",
                    surface.width(),
                    surface.height(),
                    binding.width,
                    binding.height
                );
                self.streams.remove(&stream);
                return;
            }
            match crate::embedded_presentation::wrap_surface_texture(device, &surface) {
                Ok(texture) => slots.push(WindowSlot {
                    texture,
                    _surface: surface,
                }),
                Err(error) => {
                    eprintln!("app window {stream}: {error:#}");
                    self.streams.remove(&stream);
                    return;
                }
            }
        }
        eprintln!(
            "LIMEN_APP_WINDOW_STREAM:stream={stream},generation={},size={}x{},slots={}",
            binding.generation,
            binding.width,
            binding.height,
            slots.len()
        );
        self.streams.insert(
            stream,
            Stream {
                generation: binding.generation,
                layout: AppWindowLayout {
                    width: binding.width,
                    height: binding.height,
                    stride: binding.stride,
                    format: binding.format,
                },
                resources: binding.resources,
                slots,
                free: Arc::new(AtomicU32::new(state.free)),
                writing: Arc::new(AtomicU32::new(0)),
                last_slot: state.slots.saturating_sub(1),
                refreshed: Instant::now(),
            },
        );
    }

    fn claim_slot(&mut self, client: &PresentationClient, stream: u32) -> Option<u8> {
        let entry = self.streams.get_mut(&stream)?;
        let slots = u8::try_from(entry.slots.len()).ok()?;
        let pick = |entry: &Stream| {
            next_window_slot(
                entry.free.load(Ordering::Acquire),
                entry.writing.load(Ordering::Acquire),
                slots,
                entry.last_slot,
            )
        };
        let slot = pick(entry).or_else(|| {
            // Home releases slots after presenting; ask for its current mask.
            if entry.refreshed.elapsed() < STATE_REFRESH {
                return None;
            }
            entry.refreshed = Instant::now();
            match client.window_stream(stream) {
                Ok(Some(state)) if state.binding.generation == entry.generation => {
                    entry.free.store(state.free, Ordering::Release);
                    pick(entry)
                }
                _ => None,
            }
        })?;
        entry.last_slot = slot;
        entry.free.fetch_and(!(1 << slot), Ordering::AcqRel);
        entry.writing.fetch_or(1 << slot, Ordering::AcqRel);
        Some(slot)
    }

    /// Copy one capture. `Ok(false)`: dropped, `completion` already finished.
    pub(crate) fn present(
        &mut self,
        client: &PresentationClient,
        queue: &ProtocolObject<dyn MTLCommandQueue>,
        frame: &AppWindowFrame,
        completion: SourceReadCompletion,
    ) -> Result<bool> {
        if frame.texture.is_null() {
            completion.finish(true);
            bail!("renderer returned a null app window texture");
        }
        let current = self.streams.get(&frame.stream).is_some_and(|entry| {
            entry.generation == frame.generation && entry.resources.contains(&frame.resource_id)
        });
        let Some(slot) = current
            .then(|| self.claim_slot(client, frame.stream))
            .flatten()
        else {
            self.dropped = self.dropped.saturating_add(1);
            completion.finish(true);
            return Ok(false);
        };
        let entry = &self.streams[&frame.stream];
        let target = &entry.slots[usize::from(slot)].texture;
        // SAFETY: the device keeps the handle alive until `completion` ends.
        let source = unsafe { &*frame.texture.cast::<ProtocolObject<dyn MTLTexture>>() };
        let writing = Arc::clone(&entry.writing);
        let free = Arc::clone(&entry.free);
        let Some(command_buffer) = queue.commandBuffer() else {
            writing.fetch_and(!(1 << slot), Ordering::AcqRel);
            free.fetch_or(1 << slot, Ordering::AcqRel);
            completion.finish(true);
            bail!("Metal could not create an app window command buffer");
        };
        let Some(encoder) = command_buffer.blitCommandEncoder() else {
            writing.fetch_and(!(1 << slot), Ordering::AcqRel);
            free.fetch_or(1 << slot, Ordering::AcqRel);
            completion.finish(true);
            bail!("Metal could not create an app window blit encoder");
        };
        unsafe {
            encoder.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                source,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize {
                    width: frame.width as usize,
                    height: frame.height as usize,
                    depth: 1,
                },
                target,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
            );
        }
        encoder.endEncoding();
        let client = client.clone();
        let (stream, generation, resource, sequence) = (
            frame.stream,
            frame.generation,
            frame.resource_id,
            frame.sequence,
        );
        let block = RcBlock::new(
            move |buffer: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let copied =
                    unsafe { buffer.as_ref() }.status() == MTLCommandBufferStatus::Completed;
                // The guest may reuse its buffer from here on.
                completion.finish(copied);
                let published = copied
                    && match client.window_frame_ready(stream, generation, resource, slot, sequence)
                    {
                        Ok(mask) => {
                            free.store(mask, Ordering::Release);
                            true
                        }
                        Err(error) => {
                            eprintln!("app window {stream}: frame {sequence} not shown: {error}");
                            false
                        }
                    };
                if !published {
                    free.fetch_or(1 << slot, Ordering::AcqRel);
                }
                writing.fetch_and(!(1 << slot), Ordering::AcqRel);
            },
        );
        unsafe { command_buffer.addCompletedHandler(RcBlock::as_ptr(&block)) };
        command_buffer.commit();
        self.frames = self.frames.saturating_add(1);
        if self.frames == 1 || self.frames.is_power_of_two() {
            eprintln!(
                "LIMEN_APP_WINDOW_FRAMES:copied={},dropped={}",
                self.frames, self.dropped
            );
        }
        Ok(true)
    }
}
