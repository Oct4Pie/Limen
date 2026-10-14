#![allow(unsafe_code)]

use std::{ffi::c_void, ptr::NonNull};

use anyhow::{Context, Result, bail};

use super::sound::{AudioFormat, AudioReceipt, AudioSink};

unsafe extern "C" {
    fn limen_audio_output_new(sample_rate: u32, channels: u32, bits_per_sample: u32)
    -> *mut c_void;
    fn limen_audio_output_write(output: *mut c_void, bytes: *const u8, length: usize) -> i32;
    fn limen_audio_output_free(output: *mut c_void);
    fn limen_audio_output_completed_bytes(output: *mut c_void) -> u64;
}

/// Safe Rust owner for the tiny `AudioToolbox` C bridge. The bridge owns the
/// callback/buffer lifetime; the virtio-snd device only supplies interleaved
/// signed PCM periods.
pub(super) struct CoreAudioSink {
    output: Option<NonNull<c_void>>,
    format: Option<AudioFormat>,
    bytes: u64,
    hash: u64,
}

impl Default for CoreAudioSink {
    fn default() -> Self {
        Self {
            output: None,
            format: None,
            bytes: 0,
            hash: 0xcbf2_9ce4_8422_2325,
        }
    }
}

impl AudioSink for CoreAudioSink {
    fn completed_bytes(&self) -> u64 {
        self.output.map_or(0, |output| {
            // The bridge reads the callback counter under its own mutex.
            unsafe { limen_audio_output_completed_bytes(output.as_ptr()) }
        })
    }

    fn write(&mut self, format: AudioFormat, pcm: &[u8]) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        if let Some(current) = self.format {
            if current != format {
                bail!("virtio-snd changed host PCM format while playback was active");
            }
        } else {
            let raw = unsafe {
                limen_audio_output_new(
                    format.sample_rate,
                    u32::from(format.channels),
                    u32::from(format.bits_per_sample),
                )
            };
            self.output = Some(
                NonNull::new(raw)
                    .context("AudioToolbox could not create Limen's default output queue")?,
            );
            self.format = Some(format);
        }
        let output = self.output.context("Limen audio output disappeared")?;
        let status = unsafe { limen_audio_output_write(output.as_ptr(), pcm.as_ptr(), pcm.len()) };
        if status != 0 {
            bail!("AudioToolbox output queue rejected PCM data with status {status}");
        }
        self.bytes = self
            .bytes
            .checked_add(u64::try_from(pcm.len())?)
            .context("audio byte count overflow")?;
        for byte in pcm {
            self.hash ^= u64::from(*byte);
            self.hash = self.hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<AudioReceipt> {
        Ok(AudioReceipt {
            bytes: self.bytes,
            fnv1a64: self.hash,
        })
    }
}

impl Drop for CoreAudioSink {
    fn drop(&mut self) {
        if let Some(output) = self.output.take() {
            unsafe { limen_audio_output_free(output.as_ptr()) };
        }
    }
}
