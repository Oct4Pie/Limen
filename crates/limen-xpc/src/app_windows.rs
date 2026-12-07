//! Home-side registry of exported guest windows.
//!
//! Home's main thread registers each stream's binding and `IOSurface` slots and
//! presents ready frames. The VMM reaches the registry over Home's relay: it
//! copies a guest capture buffer into a free slot, then publishes it. A frame
//! naming another stream's resource, an older generation or a busy slot is
//! rejected, so a late copy can never show up in a resized or closed window.

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};

pub const MAX_WINDOW_STREAMS: usize = 32;
pub const MAX_WINDOW_SLOTS: usize = 4;

/// The guest's description of one stream generation, as Home accepted it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBinding {
    pub stream: u32,
    pub generation: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub resources: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowStreamState {
    pub binding: WindowBinding,
    pub slots: u8,
    /// Bit per slot that Home is not presenting.
    pub free: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadyWindowFrame {
    pub stream: u32,
    pub generation: u32,
    pub slot: u8,
    pub sequence: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowFrameRejection {
    UnknownStream,
    StaleGeneration,
    WrongResource,
    InvalidSlot,
    SlotBusy,
}

impl std::fmt::Display for WindowFrameRejection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::UnknownStream => "unknown app window stream",
            Self::StaleGeneration => "stale app window generation",
            Self::WrongResource => "resource is not one of this stream's buffers",
            Self::InvalidSlot => "invalid app window slot",
            Self::SlotBusy => "app window slot is still being presented",
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WindowStreamCounters {
    pub accepted: u64,
    pub unknown_stream: u64,
    pub stale_generation: u64,
    pub wrong_resource: u64,
    pub invalid_slot: u64,
    pub slot_busy: u64,
}

struct Stream<S> {
    binding: WindowBinding,
    surfaces: Vec<S>,
    busy: u32,
    ready: VecDeque<ReadyWindowFrame>,
}

pub struct WindowStreams<S> {
    streams: BTreeMap<u32, Stream<S>>,
    counters: WindowStreamCounters,
}

impl<S> Default for WindowStreams<S> {
    fn default() -> Self {
        Self {
            streams: BTreeMap::new(),
            counters: WindowStreamCounters::default(),
        }
    }
}

impl<S: Clone> WindowStreams<S> {
    /// Replace the stream's binding. Frames of an earlier generation are dropped.
    pub fn register(&mut self, binding: WindowBinding, surfaces: Vec<S>) -> bool {
        if binding.stream == 0
            || surfaces.is_empty()
            || surfaces.len() > MAX_WINDOW_SLOTS
            || binding.resources.is_empty()
            || (!self.streams.contains_key(&binding.stream)
                && self.streams.len() >= MAX_WINDOW_STREAMS)
        {
            return false;
        }
        self.streams.insert(
            binding.stream,
            Stream {
                binding,
                surfaces,
                busy: 0,
                ready: VecDeque::new(),
            },
        );
        true
    }

    pub fn unregister(&mut self, stream: u32) {
        self.streams.remove(&stream);
    }

    #[must_use]
    pub fn state(&self, stream: u32) -> Option<WindowStreamState> {
        let entry = self.streams.get(&stream)?;
        let slots = u8::try_from(entry.surfaces.len()).ok()?;
        Some(WindowStreamState {
            binding: entry.binding.clone(),
            slots,
            free: ((1_u32 << slots) - 1) & !entry.busy,
        })
    }

    /// # Errors
    /// Rejects unknown streams, older generations and slots outside the pool.
    pub fn surface(
        &self,
        stream: u32,
        generation: u32,
        slot: u8,
    ) -> Result<S, WindowFrameRejection> {
        let entry = self.current(stream, generation)?;
        entry
            .surfaces
            .get(usize::from(slot))
            .cloned()
            .ok_or(WindowFrameRejection::InvalidSlot)
    }

    /// The VMM finished copying `resource` into `slot`. Returns the free mask.
    ///
    /// # Errors
    /// Rejects frames that don't belong to the current generation of the stream.
    pub fn frame_ready(
        &mut self,
        stream: u32,
        generation: u32,
        resource: u32,
        slot: u8,
        sequence: u32,
    ) -> Result<u32, WindowFrameRejection> {
        let result = self.accept(stream, generation, resource, slot, sequence);
        let counter = match result {
            Ok(_) => &mut self.counters.accepted,
            Err(WindowFrameRejection::UnknownStream) => &mut self.counters.unknown_stream,
            Err(WindowFrameRejection::StaleGeneration) => &mut self.counters.stale_generation,
            Err(WindowFrameRejection::WrongResource) => &mut self.counters.wrong_resource,
            Err(WindowFrameRejection::InvalidSlot) => &mut self.counters.invalid_slot,
            Err(WindowFrameRejection::SlotBusy) => &mut self.counters.slot_busy,
        };
        *counter = counter.saturating_add(1);
        result
    }

    fn accept(
        &mut self,
        stream: u32,
        generation: u32,
        resource: u32,
        slot: u8,
        sequence: u32,
    ) -> Result<u32, WindowFrameRejection> {
        self.current(stream, generation)?;
        let entry = self.streams.get_mut(&stream).expect("checked stream");
        if !entry.binding.resources.contains(&resource) {
            return Err(WindowFrameRejection::WrongResource);
        }
        if usize::from(slot) >= entry.surfaces.len() {
            return Err(WindowFrameRejection::InvalidSlot);
        }
        let bit = 1_u32 << slot;
        if entry.busy & bit != 0 {
            return Err(WindowFrameRejection::SlotBusy);
        }
        entry.busy |= bit;
        entry.ready.push_back(ReadyWindowFrame {
            stream,
            generation,
            slot,
            sequence,
        });
        Ok(((1_u32 << entry.surfaces.len()) - 1) & !entry.busy)
    }

    /// Frames in arrival order. Home presents the newest of each stream and
    /// releases the others.
    pub fn take_ready(&mut self) -> Vec<ReadyWindowFrame> {
        self.streams
            .values_mut()
            .flat_map(|entry| entry.ready.drain(..))
            .collect()
    }

    /// Home finished with a slot. Stale generations are ignored.
    pub fn release(&mut self, stream: u32, generation: u32, slot: u8) -> bool {
        let Some(entry) = self.streams.get_mut(&stream) else {
            return false;
        };
        if entry.binding.generation != generation || usize::from(slot) >= entry.surfaces.len() {
            return false;
        }
        let bit = 1_u32 << slot;
        let was_busy = entry.busy & bit != 0;
        entry.busy &= !bit;
        was_busy
    }

    #[must_use]
    pub fn counters(&self) -> WindowStreamCounters {
        self.counters
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }

    fn current(&self, stream: u32, generation: u32) -> Result<&Stream<S>, WindowFrameRejection> {
        let entry = self
            .streams
            .get(&stream)
            .ok_or(WindowFrameRejection::UnknownStream)?;
        if entry.binding.generation != generation {
            return Err(WindowFrameRejection::StaleGeneration);
        }
        Ok(entry)
    }
}

/// VMM-side choice of the next slot to write: free in Home and not being
/// written locally.
#[must_use]
pub fn next_window_slot(free: u32, writing: u32, slots: u8, after: u8) -> Option<u8> {
    #[allow(clippy::cast_possible_truncation)] // MAX_WINDOW_SLOTS is 4.
    let slots = slots.min(MAX_WINDOW_SLOTS as u8);
    (0..slots)
        .map(|offset| (after.wrapping_add(1).wrapping_add(offset)) % slots.max(1))
        .find(|slot| (free & !writing) & (1_u32 << slot) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(stream: u32, generation: u32, resources: &[u32]) -> WindowBinding {
        WindowBinding {
            stream,
            generation,
            width: 696,
            height: 494,
            stride: 2784,
            format: u32::from_le_bytes(*b"XR24"),
            resources: resources.to_vec(),
        }
    }

    #[test]
    fn wrong_resource_and_stale_generation_are_cancelled() {
        let mut streams = WindowStreams::default();
        assert!(streams.register(binding(1, 1, &[128, 130]), vec!["a0", "a1", "a2"]));
        assert_eq!(
            streams.frame_ready(1, 1, 736, 0, 1),
            Err(WindowFrameRejection::WrongResource)
        );
        assert_eq!(streams.frame_ready(1, 1, 128, 0, 1), Ok(0b110));
        // The guest resized: generation 2 replaces the pool, and a copy that
        // finished for generation 1 can't be shown or reuse a new slot.
        assert!(streams.register(binding(1, 2, &[140, 142]), vec!["b0", "b1", "b2"]));
        assert!(streams.take_ready().is_empty());
        assert_eq!(
            streams.frame_ready(1, 1, 130, 1, 2),
            Err(WindowFrameRejection::StaleGeneration)
        );
        assert_eq!(
            streams.surface(1, 1, 0),
            Err(WindowFrameRejection::StaleGeneration)
        );
        assert!(!streams.release(1, 1, 0));
        assert_eq!(streams.surface(1, 2, 2), Ok("b2"));
        assert_eq!(
            streams.surface(1, 2, 3),
            Err(WindowFrameRejection::InvalidSlot)
        );
        assert_eq!(
            streams.frame_ready(1, 2, 128, 0, 3),
            Err(WindowFrameRejection::WrongResource)
        );
        assert_eq!(streams.frame_ready(1, 2, 142, 2, 3), Ok(0b011));
        let counters = streams.counters();
        assert_eq!(
            (
                counters.accepted,
                counters.wrong_resource,
                counters.stale_generation
            ),
            (2, 2, 1)
        );
        streams.unregister(1);
        assert_eq!(
            streams.frame_ready(1, 2, 142, 0, 4),
            Err(WindowFrameRejection::UnknownStream)
        );
    }

    #[test]
    fn idle_sibling_gets_no_frames_and_slots_turn_over() {
        let mut streams = WindowStreams::default();
        assert!(streams.register(binding(1, 1, &[10, 11]), vec![0, 1]));
        assert!(streams.register(binding(2, 1, &[20, 21]), vec![0, 1]));
        assert_eq!(streams.frame_ready(1, 1, 10, 0, 1), Ok(0b10));
        assert_eq!(streams.frame_ready(1, 1, 11, 1, 2), Ok(0b00));
        assert_eq!(
            streams.frame_ready(1, 1, 10, 0, 3),
            Err(WindowFrameRejection::SlotBusy)
        );
        let ready = streams.take_ready();
        assert_eq!(ready.len(), 2);
        assert!(ready.iter().all(|frame| frame.stream == 1));
        assert_eq!(streams.state(2).unwrap().free, 0b11);
        assert!(streams.release(1, 1, 0));
        assert!(!streams.release(1, 1, 0));
        assert_eq!(streams.state(1).unwrap().free, 0b01);
        assert!(streams.take_ready().is_empty());
    }

    #[test]
    fn registration_is_bounded() {
        let mut streams = WindowStreams::default();
        assert!(!streams.register(binding(0, 1, &[1]), vec![0]));
        assert!(!streams.register(binding(1, 1, &[]), vec![0]));
        assert!(!streams.register(binding(1, 1, &[1]), Vec::new()));
        assert!(!streams.register(binding(1, 1, &[1]), vec![0; MAX_WINDOW_SLOTS + 1]));
        for stream in 1..=u32::try_from(MAX_WINDOW_STREAMS).unwrap() {
            assert!(streams.register(binding(stream, 1, &[stream]), vec![0]));
        }
        assert!(!streams.register(binding(999, 1, &[1]), vec![0]));
        assert!(streams.register(binding(1, 2, &[1]), vec![0]));
    }

    #[test]
    fn slot_choice_skips_busy_and_written_slots() {
        assert_eq!(next_window_slot(0b111, 0, 3, 0), Some(1));
        assert_eq!(next_window_slot(0b101, 0b100, 3, 0), Some(0));
        assert_eq!(next_window_slot(0b011, 0b011, 3, 2), None);
        assert_eq!(next_window_slot(0, 0, 0, 0), None);
    }
}
