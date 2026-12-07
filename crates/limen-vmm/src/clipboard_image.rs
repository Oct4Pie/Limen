//! Chunked PNG clipboard transfers between the Mac and the guest agent.
//!
//! One transfer at a time. Each image is named by its SHA-256 so an image
//! that just crossed one way is not sent back.

use base64::Engine as _;
use limen_protocol::{
    CLIPBOARD_IMAGE_CHUNK_BYTES, ClipboardImageInfo, MAX_CLIPBOARD_IMAGE_BYTES, RequestCommand,
};
use sha2::{Digest, Sha256};

pub(crate) fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

#[derive(Default)]
pub(crate) struct ImageTransfer {
    /// Guest to Mac: name, size and bytes so far.
    incoming: Option<(String, u64, Vec<u8>)>,
    /// Mac to guest: name, bytes and the offset of the chunk in flight.
    outgoing: Option<(String, Vec<u8>, usize)>,
    /// The image last taken from the guest or given to it.
    last: Option<String>,
}

impl ImageTransfer {
    pub(crate) fn busy(&self) -> bool {
        self.incoming.is_some() || self.outgoing.is_some()
    }

    pub(crate) fn cancel(&mut self) {
        self.incoming = None;
        self.outgoing = None;
    }

    pub(crate) fn reset(&mut self) {
        self.cancel();
        self.last = None;
    }

    /// The guest offers an image; fetch it unless it is the one already shared.
    pub(crate) fn offer_guest(&mut self, info: &ClipboardImageInfo) -> bool {
        if self.busy()
            || self.last.as_deref() == Some(info.sha256.as_str())
            || info.bytes == 0
            || info.bytes > MAX_CLIPBOARD_IMAGE_BYTES
        {
            return false;
        }
        self.last = Some(info.sha256.clone());
        self.incoming = Some((info.sha256.clone(), info.bytes, Vec::new()));
        true
    }

    /// A Mac image to send; false when it is the one the guest just gave.
    pub(crate) fn offer_mac(&mut self, bytes: Vec<u8>) -> bool {
        if self.busy() || bytes.is_empty() || bytes.len() as u64 > MAX_CLIPBOARD_IMAGE_BYTES {
            return false;
        }
        let sha = sha256(&bytes);
        if self.last.as_deref() == Some(sha.as_str()) {
            return false;
        }
        self.last = Some(sha.clone());
        self.outgoing = Some((sha, bytes, 0));
        true
    }

    /// The next request of the transfer in progress.
    pub(crate) fn next_command(&self) -> Option<RequestCommand> {
        if let Some((sha256, _, bytes)) = &self.incoming {
            return Some(RequestCommand::GetClipboardImage {
                sha256: sha256.clone(),
                offset: bytes.len() as u64,
            });
        }
        let (sha256, bytes, offset) = self.outgoing.as_ref()?;
        let end = (offset + CLIPBOARD_IMAGE_CHUNK_BYTES).min(bytes.len());
        Some(RequestCommand::SetClipboardImage {
            sha256: sha256.clone(),
            total: bytes.len() as u64,
            offset: *offset as u64,
            data: base64::engine::general_purpose::STANDARD.encode(&bytes[*offset..end]),
        })
    }

    /// A guest chunk arrived; the whole image once it is complete and intact.
    ///
    /// # Errors
    /// A chunk that is not base64, overruns the size, or a wrong checksum.
    pub(crate) fn guest_chunk(&mut self, data: &str) -> Result<Option<Vec<u8>>, &'static str> {
        let Some((sha, total, bytes)) = self.incoming.as_mut() else {
            return Err("no guest image transfer is running");
        };
        let chunk = match base64::engine::general_purpose::STANDARD.decode(data) {
            Ok(chunk) if !chunk.is_empty() && chunk.len() <= CLIPBOARD_IMAGE_CHUNK_BYTES => chunk,
            _ => {
                self.incoming = None;
                return Err("guest clipboard image chunk is malformed");
            }
        };
        bytes.extend_from_slice(&chunk);
        if (bytes.len() as u64) < *total {
            return Ok(None);
        }
        let (sha, total, bytes) = (sha.clone(), *total, std::mem::take(bytes));
        self.incoming = None;
        if bytes.len() as u64 != total || sha256(&bytes) != sha {
            return Err("guest clipboard image does not match its checksum");
        }
        Ok(Some(bytes))
    }

    /// The guest took the chunk in flight.
    pub(crate) fn mac_chunk_sent(&mut self, complete: bool) {
        let Some((_, bytes, offset)) = self.outgoing.as_mut() else {
            return;
        };
        *offset = (*offset + CLIPBOARD_IMAGE_CHUNK_BYTES).min(bytes.len());
        if complete || *offset >= bytes.len() {
            self.outgoing = None;
        }
    }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation)] // Small test sizes.
mod tests {
    use super::*;

    fn image(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn a_guest_image_arrives_in_chunks_once() {
        let bytes = image(CLIPBOARD_IMAGE_CHUNK_BYTES * 2 + 5);
        let info = ClipboardImageInfo {
            bytes: bytes.len() as u64,
            sha256: sha256(&bytes),
        };
        let mut transfer = ImageTransfer::default();
        assert!(transfer.offer_guest(&info));
        let engine = base64::engine::general_purpose::STANDARD;
        let mut done = None;
        for chunk in bytes.chunks(CLIPBOARD_IMAGE_CHUNK_BYTES) {
            let Some(RequestCommand::GetClipboardImage { offset, .. }) = transfer.next_command()
            else {
                panic!("expected a chunk request");
            };
            assert_eq!(
                offset as usize,
                chunk.as_ptr() as usize - bytes.as_ptr() as usize
            );
            done = transfer.guest_chunk(&engine.encode(chunk)).unwrap();
        }
        assert_eq!(done.as_deref(), Some(bytes.as_slice()));
        assert!(!transfer.busy());
        // Neither the same guest image nor its echo from the Mac goes again.
        assert!(!transfer.offer_guest(&info));
        assert!(!transfer.offer_mac(bytes));
    }

    #[test]
    fn a_corrupt_guest_image_is_dropped() {
        let bytes = image(10);
        let mut transfer = ImageTransfer::default();
        assert!(transfer.offer_guest(&ClipboardImageInfo {
            bytes: 10,
            sha256: "0".repeat(64),
        }));
        let engine = base64::engine::general_purpose::STANDARD;
        assert!(transfer.guest_chunk(&engine.encode(&bytes)).is_err());
        assert!(!transfer.busy());
    }

    #[test]
    fn a_mac_image_goes_out_in_chunks() {
        let bytes = image(CLIPBOARD_IMAGE_CHUNK_BYTES + 1);
        let mut transfer = ImageTransfer::default();
        assert!(transfer.offer_mac(bytes.clone()));
        let Some(RequestCommand::SetClipboardImage {
            offset: 0, total, ..
        }) = transfer.next_command()
        else {
            panic!("expected the first chunk");
        };
        assert_eq!(total, bytes.len() as u64);
        transfer.mac_chunk_sent(false);
        let Some(RequestCommand::SetClipboardImage { offset, data, .. }) = transfer.next_command()
        else {
            panic!("expected the last chunk");
        };
        assert_eq!(offset as usize, CLIPBOARD_IMAGE_CHUNK_BYTES);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap(),
            [bytes[CLIPBOARD_IMAGE_CHUNK_BYTES]]
        );
        transfer.mac_chunk_sent(true);
        assert!(transfer.next_command().is_none());
        assert!(!transfer.offer_mac(bytes));
    }
}
