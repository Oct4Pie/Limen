//! Versioned, bounded protocol for Asterion's isolated renderer process.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;
pub const MAX_RESOURCE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_SESSION_RESOURCE_BYTES: u64 = 1024 * 1024 * 1024;

const MAGIC: [u8; 4] = *b"ASRP";
const HEADER_BYTES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub body: RequestBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "kebab-case")]
pub enum RequestBody {
    Hello {
        host_version: String,
        minimum_protocol: u16,
        maximum_protocol: u16,
        session_id: String,
        host_timestamp_ns: u64,
    },
    CreateResource {
        context_id: u64,
        resource_id: u64,
        size_bytes: u64,
    },
    Submit {
        context_id: u64,
        fence_id: u64,
        resource_ids: Vec<u64>,
    },
    ReleaseResource {
        context_id: u64,
        resource_id: u64,
    },
    Shutdown,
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
        renderer_version: String,
        protocol_version: u16,
        process_id: u32,
        renderer_timestamp_ns: u64,
    },
    ResourceCreated {
        resource_id: u64,
        total_resource_bytes: u64,
    },
    FenceComplete {
        fence_id: u64,
        started_ns: u64,
        completed_ns: u64,
    },
    ResourceReleased {
        resource_id: u64,
        total_resource_bytes: u64,
    },
    ShutdownAccepted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteError {
    pub code: String,
    pub message: String,
    pub fatal: bool,
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("renderer transport I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid renderer protocol frame header")]
    InvalidHeader,
    #[error("renderer protocol version {0} is unsupported; expected {PROTOCOL_VERSION}")]
    UnsupportedVersion(u16),
    #[error("renderer frame declares {declared} payload bytes; maximum is {maximum}")]
    Oversized { declared: usize, maximum: usize },
    #[error("renderer protocol payload is invalid JSON: {0}")]
    InvalidPayload(#[from] serde_json::Error),
}

/// Writes a request as one bounded renderer-protocol frame.
///
/// # Errors
///
/// Returns an error for serialization, size-limit, or transport failures.
pub fn write_request(writer: &mut impl Write, request: &Request) -> Result<(), ProtocolError> {
    write_frame(writer, request)
}

/// Reads one renderer request. Clean EOF between frames returns `None`.
///
/// # Errors
///
/// Returns an error for truncated or malformed frames and transport failures.
pub fn read_request(reader: &mut impl Read) -> Result<Option<Request>, ProtocolError> {
    read_frame(reader)
}

/// Writes a response as one bounded renderer-protocol frame.
///
/// # Errors
///
/// Returns an error for serialization, size-limit, or transport failures.
pub fn write_response(writer: &mut impl Write, response: &Response) -> Result<(), ProtocolError> {
    write_frame(writer, response)
}

/// Reads one renderer response. Clean EOF between frames returns `None`.
///
/// # Errors
///
/// Returns an error for truncated or malformed frames and transport failures.
pub fn read_response(reader: &mut impl Read) -> Result<Option<Response>, ProtocolError> {
    read_frame(reader)
}

fn write_frame(writer: &mut impl Write, value: &impl Serialize) -> Result<(), ProtocolError> {
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(ProtocolError::Oversized {
            declared: payload.len(),
            maximum: MAX_PAYLOAD_BYTES,
        });
    }
    let length = u32::try_from(payload.len()).map_err(|_| ProtocolError::Oversized {
        declared: payload.len(),
        maximum: MAX_PAYLOAD_BYTES,
    })?;
    let mut header = [0_u8; HEADER_BYTES];
    header[0..4].copy_from_slice(&MAGIC);
    header[4..6].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    header[8..12].copy_from_slice(&length.to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

fn read_frame<T: for<'de> Deserialize<'de>>(
    reader: &mut impl Read,
) -> Result<Option<T>, ProtocolError> {
    let mut header = [0_u8; HEADER_BYTES];
    match reader.read(&mut header[..1]) {
        Ok(0) => return Ok(None),
        Ok(_) => reader.read_exact(&mut header[1..])?,
        Err(error) => return Err(error.into()),
    }
    if header[0..4] != MAGIC || header[6..8] != [0, 0] {
        return Err(ProtocolError::InvalidHeader);
    }
    let version = u16::from_be_bytes([header[4], header[5]]);
    if version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(version));
    }
    let declared = u32::from_be_bytes(header[8..12].try_into().unwrap()) as usize;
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
    use std::io::Cursor;

    use super::*;

    fn hello() -> Request {
        Request {
            id: 1,
            body: RequestBody::Hello {
                host_version: "0.1.0".to_owned(),
                minimum_protocol: 1,
                maximum_protocol: 1,
                session_id: "test-session".to_owned(),
                host_timestamp_ns: 42,
            },
        }
    }

    #[test]
    fn request_round_trips() {
        let mut bytes = Vec::new();
        write_request(&mut bytes, &hello()).unwrap();
        assert_eq!(
            read_request(&mut Cursor::new(bytes)).unwrap(),
            Some(hello())
        );
    }

    #[test]
    fn rejects_oversized_length_before_allocating() {
        let mut header = [0_u8; HEADER_BYTES];
        header[0..4].copy_from_slice(&MAGIC);
        header[4..6].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
        header[8..12].copy_from_slice(&u32::try_from(MAX_PAYLOAD_BYTES + 1).unwrap().to_be_bytes());
        let error = read_request(&mut Cursor::new(header)).unwrap_err();
        assert!(matches!(error, ProtocolError::Oversized { .. }));
    }
}
