//! Signed update offers. Installation always requires a separate user action.
use crate::{RuntimeManifestSignature, decode_manifest_public_key};
use serde::{Deserialize, Serialize};

/// Opt-in release channel; stable remains the default for existing settings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
    Alpha,
}

impl UpdateChannel {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Alpha => "alpha",
        }
    }

    #[must_use]
    pub const fn accepts(self, channel: Self) -> bool {
        matches!(
            (self, channel),
            (Self::Alpha, _)
                | (Self::Beta, Self::Beta | Self::Stable)
                | (Self::Stable, Self::Stable)
        )
    }
}

/// Automatic checks are off until the player chooses them. No installer runs.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdatePreferences {
    #[serde(default)]
    pub channel: UpdateChannel,
    #[serde(default)]
    pub check_at_startup: bool,
}

/// One immutable per-channel release feed, signed as exact JSON bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateFeed {
    pub schema_version: u32,
    pub channel: UpdateChannel,
    pub tag: String,
    pub version: String,
    pub expires_unix: u64,
    pub download_url: String,
    pub sha256: String,
    pub size: u64,
}

/// Accept only Limen's release tag grammar; numeric prerelease fields use
/// `SemVer` precedence, so alpha.10 follows alpha.2 and stable follows beta.
///
/// # Errors
/// Returns an error for versions outside the supported release tag grammar.
pub fn release_tag(tag: &str) -> Result<(semver::Version, UpdateChannel), String> {
    let version = semver::Version::parse(tag.strip_prefix('v').ok_or("missing v prefix")?)
        .map_err(|_| "invalid release version")?;
    if !version.build.is_empty() {
        return Err("build metadata is not a release channel".into());
    }
    let channel = if version.pre.is_empty() {
        UpdateChannel::Stable
    } else {
        let (name, number) = version
            .pre
            .as_str()
            .split_once('.')
            .ok_or("invalid prerelease")?;
        if number.is_empty() || !number.bytes().all(|c| c.is_ascii_digit()) {
            return Err("invalid prerelease number".into());
        }
        match name {
            "alpha" => UpdateChannel::Alpha,
            "beta" => UpdateChannel::Beta,
            _ => return Err("unknown release channel".into()),
        }
    };
    Ok((version, channel))
}

/// Verify signature before parsing any URL or version from a network response.
///
/// # Errors
/// Rejects bad signatures, expired offers, channel mismatches and foreign URLs.
#[allow(clippy::too_many_arguments)] // Trust, selection and clock inputs are explicit.
pub fn verify_feed(
    bytes: &[u8],
    signature: &str,
    public_key: &str,
    key_id: &str,
    repository: &str,
    channel: UpdateChannel,
    current: &str,
    now: u64,
) -> Result<Option<UpdateFeed>, String> {
    if bytes.len() > 65536 || signature.len() > 4096 {
        return Err("update feed is too large".into());
    }
    let key = decode_manifest_public_key(public_key).map_err(|e| e.to_string())?;
    RuntimeManifestSignature::from_toml(signature)
        .map_err(|e| e.to_string())?
        .verify(bytes, key_id, &key)
        .map_err(|e| e.to_string())?;
    let feed: UpdateFeed = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let (version, actual_channel) = release_tag(&feed.tag)?;
    let current = semver::Version::parse(current).map_err(|_| "invalid installed version")?;
    let expected_url = format!(
        "https://github.com/{repository}/releases/download/{}/Limen.dmg",
        feed.tag
    );
    if feed.schema_version != 1
        || feed.channel != actual_channel
        || !channel.accepts(actual_channel)
        || feed.version != version.to_string()
        || feed.download_url != expected_url
        || feed.expires_unix <= now
        || feed.size == 0
        || feed.sha256.len() != 64
        || !feed
            .sha256
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err("invalid update offer".into());
    }
    Ok((version > current).then_some(feed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode_manifest_public_key;
    use ed25519_dalek::SigningKey;

    #[test]
    fn channels_and_semver_order() {
        let tags = [
            "v0.2.0-alpha.2",
            "v0.2.0-alpha.10",
            "v0.2.0-beta.1",
            "v0.2.0",
        ];
        let versions: Vec<_> = tags.iter().map(|s| release_tag(s).unwrap().0).collect();
        assert!(versions.windows(2).all(|p| p[0] < p[1]));
        for invalid in ["v01.2.0", "v0.2.0-alpha.01", "v0.2.0-rc.1", "v0.2.0+build"] {
            assert!(release_tag(invalid).is_err(), "{invalid}");
        }
        assert!(!UpdateChannel::Stable.accepts(UpdateChannel::Beta));
        assert!(UpdateChannel::Beta.accepts(UpdateChannel::Stable));
        assert_eq!(UpdatePreferences::default().channel, UpdateChannel::Stable);
        assert!(!UpdatePreferences::default().check_at_startup);
    }

    #[test]
    fn signed_offer_rejects_tampering_channel_expiry_and_old_versions() {
        let key = SigningKey::from_bytes(&[41; 32]);
        let feed = UpdateFeed {
            schema_version: 1,
            channel: UpdateChannel::Beta,
            tag: "v0.2.0-beta.10".into(),
            version: "0.2.0-beta.10".into(),
            expires_unix: 200,
            download_url:
                "https://github.com/example/limen/releases/download/v0.2.0-beta.10/Limen.dmg".into(),
            sha256: "a".repeat(64),
            size: 100,
        };
        let bytes = serde_json::to_vec(&feed).unwrap();
        let signature = RuntimeManifestSignature::sign(&bytes, "updates", &key)
            .to_toml()
            .unwrap();
        let public = encode_manifest_public_key(&key.verifying_key());
        let verify = |bytes: &[u8], channel, version, now| {
            verify_feed(
                bytes,
                &signature,
                &public,
                "updates",
                "example/limen",
                channel,
                version,
                now,
            )
        };
        assert!(
            verify(&bytes, UpdateChannel::Beta, "0.2.0-beta.2", 100)
                .unwrap()
                .is_some()
        );
        assert!(verify(&bytes, UpdateChannel::Stable, "0.1.0", 100).is_err());
        assert!(verify(&bytes, UpdateChannel::Beta, "0.1.0", 200).is_err());
        assert!(
            verify(&bytes, UpdateChannel::Beta, "0.2.0", 100)
                .unwrap()
                .is_none()
        );
        assert!(verify(b"{}", UpdateChannel::Beta, "0.1.0", 100).is_err());
    }
}
