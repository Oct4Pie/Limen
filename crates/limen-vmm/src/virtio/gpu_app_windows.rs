//! Guest app-window frame doorbells.
//!
//! The guest exporter owns a DRM file whose context is named
//! `limen-wexport`. It never renders; the VMM creates no renderer context for
//! it. A `TRANSFER_TO_HOST_3D` on that context with `level` set to
//! `DOORBELL_LEVEL` announces a completed capture in a host-3D blob:
//! `offset` is the stream, `stride` the generation and `layer_stride` the
//! sequence. The box is the damage. The virtqueue response waits for the copy
//! out of the blob, so the guest can't reuse the buffer while it is read.

pub(super) const EXPORT_CONTEXT_NAME: &[u8] = b"limen-wexport";
pub(super) const DOORBELL_LEVEL: u32 = 0x4C57_494E;
pub(super) const XR24: u32 = u32::from_le_bytes(*b"XR24");
pub(super) const AR24: u32 = u32::from_le_bytes(*b"AR24");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Doorbell {
    pub(super) resource: u32,
    pub(super) stream: u32,
    pub(super) generation: u32,
    pub(super) sequence: u32,
    pub(super) damage: [u32; 4],
}

pub(super) fn is_export_context(name: &[u8]) -> bool {
    name.strip_suffix(&[0]).unwrap_or(name) == EXPORT_CONTEXT_NAME
}

/// Parse a `TRANSFER_TO_HOST_3D` request already routed to an export context.
pub(super) fn parse_doorbell(request: &[u8]) -> Option<Doorbell> {
    let u32_at = |offset: usize| {
        request
            .get(offset..offset + 4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four bytes")))
    };
    if request.len() < 72 || u32_at(60)? != DOORBELL_LEVEL {
        return None;
    }
    let offset = u64::from_le_bytes(request.get(48..56)?.try_into().ok()?);
    let stream = u32::try_from(offset).ok().filter(|stream| *stream != 0)?;
    let [x, y, z, width, height, depth] = [24, 28, 32, 36, 40, 44].map(&u32_at);
    let (x, y, width, height) = (x?, y?, width?, height?);
    if z? != 0 || depth? != 1 || width == 0 || height == 0 {
        return None;
    }
    Some(Doorbell {
        resource: u32_at(56).filter(|resource| *resource != 0)?,
        stream,
        generation: u32_at(64)?,
        sequence: u32_at(68)?,
        damage: [x, y, width, height],
    })
}

/// Virtio scanout format for the capture fourcc.
pub(super) fn scanout_format(fourcc: u32) -> Option<u32> {
    match fourcc {
        AR24 => Some(1),
        XR24 => Some(2),
        _ => None,
    }
}

/// Damage must lie inside the buffer the binding describes.
pub(super) fn damage_fits(damage: [u32; 4], width: u32, height: u32) -> bool {
    let [x, y, w, h] = damage;
    x.checked_add(w).is_some_and(|right| right <= width)
        && y.checked_add(h).is_some_and(|bottom| bottom <= height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(level: u32, stream: u64, damage: [u32; 6], resource: u32) -> Vec<u8> {
        let mut bytes = vec![0_u8; 72];
        bytes[0..4].copy_from_slice(&0x0205_u32.to_le_bytes());
        for (index, value) in damage.into_iter().enumerate() {
            bytes[24 + index * 4..28 + index * 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[48..56].copy_from_slice(&stream.to_le_bytes());
        bytes[56..60].copy_from_slice(&resource.to_le_bytes());
        bytes[60..64].copy_from_slice(&level.to_le_bytes());
        bytes[64..68].copy_from_slice(&7_u32.to_le_bytes());
        bytes[68..72].copy_from_slice(&41_u32.to_le_bytes());
        bytes
    }

    #[test]
    fn doorbell_fields_round_trip_and_ordinary_transfers_do_not_match() {
        assert_eq!(
            parse_doorbell(&request(DOORBELL_LEVEL, 3, [4, 5, 0, 10, 20, 1], 128)),
            Some(Doorbell {
                resource: 128,
                stream: 3,
                generation: 7,
                sequence: 41,
                damage: [4, 5, 10, 20],
            })
        );
        for invalid in [
            request(0, 3, [0, 0, 0, 10, 20, 1], 128),
            request(DOORBELL_LEVEL, 0, [0, 0, 0, 10, 20, 1], 128),
            request(
                DOORBELL_LEVEL,
                u64::from(u32::MAX) + 1,
                [0, 0, 0, 10, 20, 1],
                128,
            ),
            request(DOORBELL_LEVEL, 3, [0, 0, 1, 10, 20, 1], 128),
            request(DOORBELL_LEVEL, 3, [0, 0, 0, 0, 20, 1], 128),
            request(DOORBELL_LEVEL, 3, [0, 0, 0, 10, 20, 2], 128),
            request(DOORBELL_LEVEL, 3, [0, 0, 0, 10, 20, 1], 0),
        ] {
            assert_eq!(parse_doorbell(&invalid), None);
        }
        assert_eq!(parse_doorbell(&[0; 71]), None);
    }

    #[test]
    fn context_name_formats_and_damage_bounds() {
        assert!(is_export_context(b"limen-wexport\0"));
        assert!(is_export_context(b"limen-wexport"));
        assert!(!is_export_context(b"limen-wexport2"));
        assert!(!is_export_context(b"labwc"));
        assert_eq!(scanout_format(XR24), Some(2));
        assert_eq!(scanout_format(AR24), Some(1));
        assert_eq!(scanout_format(u32::from_le_bytes(*b"NV12")), None);
        assert!(damage_fits([0, 0, 696, 494], 696, 494));
        assert!(!damage_fits([1, 0, 696, 494], 696, 494));
        assert!(!damage_fits([u32::MAX, 0, 2, 1], 696, 494));
    }
}
