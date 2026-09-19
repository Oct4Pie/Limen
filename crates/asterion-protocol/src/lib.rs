//! Versioned, bounded control protocol between the macOS host and Linux guest.
//!
//! The transport is any ordered byte stream. The first implementation uses
//! stdio, and the VM implementation will attach the same stream to
//! virtio-console.

use asterion_core::RuntimeCapabilities;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use thiserror::Error;

pub const PROTOCOL_VERSION: u16 = 2;
pub const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;

const MAGIC: [u8; 4] = *b"ASTR";
const HEADER_BYTES: usize = 12;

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
    Hello {
        host_version: String,
        minimum_protocol: u16,
        maximum_protocol: u16,
    },
    GetCapabilities,
    Shutdown,
    Ping {
        nonce: u64,
    },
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
    Hello {
        agent_version: String,
        protocol_version: u16,
    },
    Capabilities {
        capabilities: Box<RuntimeCapabilities>,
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
}

/// Writes one complete message to an ordered byte stream.
///
/// # Errors
///
/// Returns an error when serialization fails, the payload exceeds the protocol
/// limit, or the transport cannot accept the complete frame.
pub fn write_message(writer: &mut impl Write, message: &Message) -> Result<(), ProtocolError> {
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
    writer.write_all(&header)?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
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

    if header[0..4] != MAGIC {
        return Err(ProtocolError::InvalidMagic);
    }
    let version = u16::from_be_bytes([header[4], header[5]]);
    if version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(version));
    }
    if header[6..8] != [0, 0] {
        return Err(ProtocolError::InvalidMagic);
    }
    let declared = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if declared > MAX_PAYLOAD_BYTES {
        return Err(ProtocolError::Oversized {
            declared,
            maximum: MAX_PAYLOAD_BYTES,
        });
    }

    let mut payload = vec![0_u8; declared];
    reader.read_exact(&mut payload)?;
    Ok(Some(serde_json::from_slice(&payload)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn ping() -> Message {
        Message::Request(Request {
            id: 42,
            command: RequestCommand::Ping { nonce: 7 },
        })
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
}
