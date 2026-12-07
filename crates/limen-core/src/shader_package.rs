//! Signed, uncompressed shader bundles. No archive extractor or host replay.
//! The only installable paths are recordings and content-addressed AIR cache
//! entries. Metal archives are deliberately omitted from portable packages.
use crate::{RuntimeManifestSignature, decode_manifest_public_key};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io::{Read, Seek, SeekFrom},
};

pub const KEY_ID: &str = "limen-shaders-1";
pub const PUBLIC_KEY: &str = include_str!("../../../config/shader-signing.pub");
pub const MAX_PACKAGE: u64 = 256 * 1024 * 1024;
pub const MAX_MANIFEST: usize = 1024 * 1024;
pub const MAX_FILES: usize = 65536;
/// One piece of a piece-addressed package (a recording or one AIR entry).
pub const MAX_OBJECT: u64 = 1024 * 1024 * 1024;
/// All pieces of one piece-addressed package; storage checks still apply.
pub const MAX_PIECED: u64 = 16 * 1024 * 1024 * 1024;
pub const MAX_CHUNKS: usize = 4096;
pub const CHUNK_MAGIC: &[u8; 8] = b"LMNSCHK1";
pub const MAGIC: &[u8; 8] = b"LMNSHDR1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageKey {
    pub steam_app_id: u32,
    pub build_id: String,
    pub route: String,
    pub codegen_identity: String,
    pub converter_sha256: String,
    pub translator_revision: String,
    pub venus_revision: String,
    pub transport_revision: String,
    pub device_profile_sha256: String,
    /// Binds the entire guest component/patch bundle, in addition to revisions.
    pub runtime_sha256: String,
}
fn hex(value: &str, count: usize) -> bool {
    value.len() == count
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl PackageKey {
    /// # Errors
    /// Rejects routes outside the first supported production families and
    /// malformed build/component identities, rather than guessing a match.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.steam_app_id != 0 && self.steam_app_id != 480,
            "invalid title"
        );
        ensure!(
            !self.build_id.is_empty()
                && self.build_id.len() <= 24
                && self.build_id.bytes().all(|b| b.is_ascii_digit()),
            "invalid game build"
        );
        ensure!(
            matches!(
                self.route.as_str(),
                "dxvk-kosmickrisp" | "vkd3d-proton-kosmickrisp" | "venus-kosmickrisp"
            ),
            "unsupported shader route"
        );
        ensure!(
            [
                &self.codegen_identity,
                &self.converter_sha256,
                &self.device_profile_sha256,
                &self.runtime_sha256
            ]
            .iter()
            .all(|s| hex(s, 64)),
            "invalid shader identity"
        );
        ensure!(
            [
                &self.translator_revision,
                &self.venus_revision,
                &self.transport_revision
            ]
            .iter()
            .all(|s| hex(s, 40)),
            "invalid component revision"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub schema_version: u32,
    pub document_type: String,
    pub key: PackageKey,
    pub pipeline_count: u32,
    pub files: Vec<PackageFile>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub key: PackageKey,
    pub size: u64,
    pub sha256: String,
    pub pipeline_count: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageIndex {
    pub schema_version: u32,
    pub document_type: String,
    pub packages: Vec<IndexEntry>,
}
/// A package published as separate content-addressed pieces. The manifest is
/// the same signed document a whole package carries in its header.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PiecedEntry {
    pub key: PackageKey,
    /// SHA-256 of the signed manifest piece.
    pub manifest: String,
    pub size: u64,
    pub pipeline_count: u32,
    /// GPU family the curator prepared on, for example `apple10`.
    pub gpu_family: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkRef {
    pub sha256: String,
    pub size: u64,
    pub files: u32,
}
/// Signed list of pieces. Updates append chunks of new AIR entries, and the
/// recording grows by appending, so a player fetches only what is new.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PiecedManifest {
    pub schema_version: u32,
    pub document_type: String,
    pub key: PackageKey,
    pub pipeline_count: u32,
    pub recording: Vec<PackageFile>,
    pub chunks: Vec<ChunkRef>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChunkHeader {
    files: Vec<PackageFile>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PiecedIndex {
    pub schema_version: u32,
    pub document_type: String,
    pub packages: Vec<PiecedEntry>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedDocument {
    pub schema_version: u32,
    pub key_id: String,
    pub payload: String,
    pub signature: String,
}

/// Verify exact payload bytes before parsing any key, size or file path.
/// # Errors
/// Rejects unsigned, malformed, oversized, foreign-key or mis-signed documents.
pub fn verify_document(bytes: &[u8], public_key: &str) -> Result<Vec<u8>> {
    ensure!(bytes.len() <= MAX_MANIFEST * 2, "signed document too large");
    let envelope: SignedDocument = serde_json::from_slice(bytes)?;
    ensure!(
        envelope.payload.len() <= MAX_MANIFEST * 4 / 3 + 4,
        "payload too large"
    );
    let payload = STANDARD.decode(envelope.payload)?;
    ensure!(payload.len() <= MAX_MANIFEST, "payload too large");
    RuntimeManifestSignature {
        schema_version: envelope.schema_version,
        key_id: envelope.key_id,
        signature: envelope.signature,
    }
    .verify(&payload, KEY_ID, &decode_manifest_public_key(public_key)?)?;
    Ok(payload)
}

/// # Errors
/// Rejects any invalid entry, excessive count, duplicate package or wrong document.
pub fn verify_index(bytes: &[u8], public_key: &str) -> Result<PackageIndex> {
    let index: PackageIndex = serde_json::from_slice(&verify_document(bytes, public_key)?)?;
    ensure!(
        index.schema_version == 1 && index.document_type == "shader-index",
        "wrong shader index"
    );
    ensure!(index.packages.len() <= 2000, "too many shader packages");
    let mut seen = BTreeSet::new();
    for p in &index.packages {
        p.key.validate()?;
        ensure!(
            p.size > 12
                && p.size <= MAX_PACKAGE
                && hex(&p.sha256, 64)
                && seen.insert(p.sha256.clone()),
            "invalid shader entry"
        );
    }
    Ok(index)
}

/// # Errors
/// Rejects any invalid entry, excessive count, duplicate manifest or wrong document.
pub fn verify_pieced_index(bytes: &[u8], public_key: &str) -> Result<PiecedIndex> {
    let index: PiecedIndex = serde_json::from_slice(&verify_document(bytes, public_key)?)?;
    ensure!(
        index.schema_version == 1 && index.document_type == "shader-index-v2",
        "wrong shader index"
    );
    ensure!(index.packages.len() <= 2000, "too many shader packages");
    let mut seen = BTreeSet::new();
    for p in &index.packages {
        p.key.validate()?;
        ensure!(
            p.size > 0
                && p.size <= MAX_PIECED
                && p.pipeline_count > 0
                && hex(&p.manifest, 64)
                && valid_gpu_family(&p.gpu_family)
                && seen.insert(p.manifest.clone()),
            "invalid shader entry"
        );
    }
    Ok(index)
}

#[must_use]
pub fn valid_gpu_family(family: &str) -> bool {
    family
        .strip_prefix("apple")
        .is_some_and(|n| (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

fn check_manifest(
    manifest: &PackageManifest,
    expected: &PackageKey,
    member_limit: u64,
) -> Result<()> {
    ensure!(
        manifest.schema_version == 1
            && manifest.document_type == "shader-package"
            && &manifest.key == expected,
        "shader key mismatch"
    );
    manifest.key.validate()?;
    ensure!(
        !manifest.files.is_empty() && manifest.files.len() <= MAX_FILES,
        "invalid member count"
    );
    let mut paths = BTreeSet::new();
    for file in &manifest.files {
        ensure!(
            valid_path(&file.path)
                && paths.insert(&file.path)
                && hex(&file.sha256, 64)
                && file.size > 0
                && file.size <= member_limit,
            "invalid member"
        );
    }
    Ok(())
}

/// Verify a signed piece-addressed manifest. Recording files and chunks are
/// verified against these hashes as they arrive.
/// # Errors
/// Rejects bad signatures, key mismatches, unsafe paths and oversized pieces.
pub fn verify_pieced_manifest(
    signed: &[u8],
    expected: &PackageKey,
    public_key: &str,
) -> Result<PiecedManifest> {
    let manifest: PiecedManifest = serde_json::from_slice(&verify_document(signed, public_key)?)?;
    ensure!(
        manifest.schema_version == 1
            && manifest.document_type == "shader-package-v2"
            && &manifest.key == expected
            && manifest.pipeline_count > 0,
        "shader key mismatch"
    );
    manifest.key.validate()?;
    let names: Vec<String> = ["profile.json", "complete.json", "recording.foz"]
        .iter()
        .map(|n| format!("recordings/{}/{n}", expected.device_profile_sha256))
        .collect();
    ensure!(
        manifest.recording.len() == 3
            && manifest.recording.iter().zip(&names).all(|(f, n)| {
                &f.path == n && hex(&f.sha256, 64) && f.size > 0 && f.size <= MAX_OBJECT
            }),
        "invalid recording pieces"
    );
    let mut seen = BTreeSet::new();
    ensure!(
        manifest.chunks.len() <= MAX_CHUNKS
            && manifest.chunks.iter().all(|c| {
                hex(&c.sha256, 64)
                    && c.size > 12
                    && c.size <= MAX_PACKAGE
                    && c.files > 0
                    && seen.insert(c.sha256.clone())
            }),
        "invalid shader chunks"
    );
    let total = manifest.recording.iter().map(|f| f.size).sum::<u64>()
        + manifest.chunks.iter().map(|c| c.size).sum::<u64>();
    ensure!(total <= MAX_PIECED, "shader package too large");
    Ok(manifest)
}

/// Read a verified chunk's header. The caller has already checked the whole
/// chunk's hash against the signed manifest; each file's hash is checked as
/// it is installed. Returns files with their data offsets.
/// # Errors
/// Rejects unknown formats, unsafe or duplicate paths and size mismatches.
pub fn chunk_files<R: Read + Seek>(reader: &mut R, files: u32) -> Result<Vec<(PackageFile, u64)>> {
    let length = reader.seek(SeekFrom::End(0))?;
    reader.rewind()?;
    let mut header = [0u8; 12];
    reader.read_exact(&mut header)?;
    ensure!(&header[..8] == CHUNK_MAGIC, "unknown chunk format");
    let size = u32::from_le_bytes(header[8..12].try_into()?) as usize;
    ensure!(size <= MAX_MANIFEST * 2, "chunk header too large");
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    let list: ChunkHeader = serde_json::from_slice(&bytes)?;
    ensure!(
        list.files.len() == files as usize
            && !list.files.is_empty()
            && list.files.len() <= MAX_FILES,
        "chunk file count mismatch"
    );
    let mut at = 12 + size as u64;
    let mut paths = BTreeSet::new();
    let mut out = Vec::with_capacity(list.files.len());
    for file in list.files {
        ensure!(
            file.path.starts_with("air/")
                && valid_path(&file.path)
                && paths.insert(file.path.clone())
                && hex(&file.sha256, 64)
                && file.size > 0,
            "invalid chunk file"
        );
        let end = at.checked_add(file.size).context("chunk too large")?;
        out.push((file, at));
        at = end;
    }
    ensure!(at == length, "chunk length mismatch");
    Ok(out)
}

/// A package never supplies absolute paths, links, executable files, caches
/// belonging to another store, or arbitrary directory names.
#[must_use]
pub fn valid_path(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["recordings", profile, name] => {
            hex(profile, 64) && matches!(*name, "profile.json" | "complete.json" | "recording.foz")
        }
        ["air", "mesa_shader_cache", prefix, key] => hex(prefix, 2) && hex(key, 62),
        _ => false,
    }
}

/// Verify every byte with bounded storage; returns data offsets for installation.
/// This format has no compression, links, sparse members or archive metadata.
/// # Errors
/// Rejects truncation, trailing bytes, duplicates, unsafe paths, key mismatches,
/// oversized members, bad signatures and altered content. No files are written.
pub fn verify_package<R: Read + Seek>(
    reader: &mut R,
    expected: &PackageKey,
    public_key: &str,
) -> Result<(PackageManifest, Vec<u64>)> {
    let length = reader.seek(SeekFrom::End(0))?;
    ensure!(
        length <= MAX_PACKAGE && length > 12,
        "invalid package length"
    );
    reader.rewind()?;
    let mut header = [0u8; 12];
    reader.read_exact(&mut header)?;
    ensure!(&header[..8] == MAGIC, "unknown package format");
    let size = u32::from_le_bytes(header[8..12].try_into()?) as usize;
    ensure!(size <= MAX_MANIFEST * 2, "manifest too large");
    let mut signed = vec![0; size];
    reader.read_exact(&mut signed)?;
    let manifest: PackageManifest = serde_json::from_slice(&verify_document(&signed, public_key)?)?;
    check_manifest(&manifest, expected, MAX_PACKAGE)?;
    let mut offsets = Vec::new();
    let mut buffer = vec![0u8; 65536];
    for file in &manifest.files {
        let at = reader.stream_position()?;
        ensure!(
            file.size > 0
                && file.size <= MAX_PACKAGE
                && at.checked_add(file.size).is_some_and(|end| end <= length),
            "member too large"
        );
        offsets.push(at);
        let mut hash = Sha256::new();
        let mut remaining = file.size;
        while remaining > 0 {
            let count = usize::try_from(remaining.min(buffer.len() as u64))?;
            reader.read_exact(&mut buffer[..count])?;
            hash.update(&buffer[..count]);
            remaining -= count as u64;
        }
        ensure!(
            format!("{:x}", hash.finalize()) == file.sha256,
            "member hash mismatch"
        );
    }
    ensure!(
        reader.stream_position()? == length,
        "trailing package bytes"
    );
    Ok((manifest, offsets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    fn signed(payload: &[u8]) -> (Vec<u8>, String) {
        let key = SigningKey::from_bytes(&[7; 32]);
        let signature = RuntimeManifestSignature::sign(payload, KEY_ID, &key);
        let envelope = SignedDocument {
            schema_version: 1,
            key_id: KEY_ID.into(),
            payload: STANDARD.encode(payload),
            signature: signature.signature,
        };
        (
            serde_json::to_vec(&envelope).unwrap(),
            crate::encode_manifest_public_key(&key.verifying_key()),
        )
    }
    #[test]
    fn signatures_strict_documents_and_path_boundaries() {
        let (bytes, key) =
            signed(br#"{"schema_version":1,"document_type":"shader-index","packages":[]}"#);
        assert!(verify_index(&bytes, &key).unwrap().packages.is_empty());
        assert!(verify_index(&bytes, PUBLIC_KEY).is_err());
        let mut bad: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        bad["payload"] = STANDARD.encode(b"wrong").into();
        assert!(verify_index(&serde_json::to_vec(&bad).unwrap(), &key).is_err());
        assert!(verify_index(&vec![0; MAX_MANIFEST * 2 + 1], &key).is_err());
        for p in [
            "../file",
            "/air/file",
            "air/../../file",
            "recordings/a/profile.json",
            "air/mesa_shader_cache/index",
            "air/mesa_shader_cache/aa/../b",
            "recordings/link",
        ] {
            assert!(!valid_path(p), "{p}");
        }
        assert!(valid_path(&format!(
            "air/mesa_shader_cache/aa/{}",
            "a".repeat(62)
        )));
    }

    #[test]
    fn package_stream_binds_key_paths_sizes_hashes_and_end() {
        let key = PackageKey {
            steam_app_id: 570,
            build_id: "123".into(),
            route: "dxvk-kosmickrisp".into(),
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
            translator_revision: "c".repeat(40),
            venus_revision: "d".repeat(40),
            transport_revision: "e".repeat(40),
            device_profile_sha256: "f".repeat(64),
            runtime_sha256: "1".repeat(64),
        };
        let data = b"AIR bytes";
        let file = PackageFile {
            path: format!("air/mesa_shader_cache/aa/{}", "b".repeat(62)),
            size: data.len() as u64,
            sha256: format!("{:x}", Sha256::digest(data)),
        };
        let mut manifest = PackageManifest {
            schema_version: 1,
            document_type: "shader-package".into(),
            key: key.clone(),
            pipeline_count: 1,
            files: vec![file],
        };
        let bundle = |manifest: &PackageManifest, tail: &[u8]| {
            let (signed, public) = signed(&serde_json::to_vec(manifest).unwrap());
            let mut bytes = MAGIC.to_vec();
            bytes.extend(u32::try_from(signed.len()).unwrap().to_le_bytes());
            bytes.extend(signed);
            bytes.extend(tail);
            (bytes, public)
        };
        let (bytes, public) = bundle(&manifest, data);
        let (read, offsets) =
            verify_package(&mut std::io::Cursor::new(&bytes), &key, &public).unwrap();
        assert_eq!(read.files.len(), 1);
        assert_eq!(&bytes[usize::try_from(offsets[0]).unwrap()..], data);
        let mut wrong = key.clone();
        wrong.build_id = "456".into();
        assert!(verify_package(&mut std::io::Cursor::new(&bytes), &wrong, &public).is_err());
        for tail in [
            b"AIR byte!".as_slice(),
            b"AIR bytes trailing".as_slice(),
            b"AIR".as_slice(),
        ] {
            let (bytes, public) = bundle(&manifest, tail);
            assert!(verify_package(&mut std::io::Cursor::new(bytes), &key, &public).is_err());
        }
        manifest.files[0].path = "../outside".into();
        let (bytes, public) = bundle(&manifest, data);
        assert!(verify_package(&mut std::io::Cursor::new(bytes), &key, &public).is_err());
        manifest.files[0].path = format!("air/mesa_shader_cache/aa/{}", "b".repeat(62));
        manifest.files.push(manifest.files[0].clone());
        let (bytes, public) = bundle(&manifest, &[data.as_slice(), data.as_slice()].concat());
        assert!(verify_package(&mut std::io::Cursor::new(bytes), &key, &public).is_err());
    }

    #[test]
    fn pieced_index_and_manifest_bind_keys_families_and_member_bounds() {
        let key = PackageKey {
            steam_app_id: 570,
            build_id: "123".into(),
            route: "dxvk-kosmickrisp".into(),
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
            translator_revision: "c".repeat(40),
            venus_revision: "d".repeat(40),
            transport_revision: "e".repeat(40),
            device_profile_sha256: "f".repeat(64),
            runtime_sha256: "1".repeat(64),
        };
        let entry = |family: &str, manifest: &str| PiecedEntry {
            key: key.clone(),
            manifest: manifest.into(),
            size: 9,
            pipeline_count: 1,
            gpu_family: family.into(),
        };
        let index = |packages: Vec<PiecedEntry>| {
            signed(
                &serde_json::to_vec(&PiecedIndex {
                    schema_version: 1,
                    document_type: "shader-index-v2".into(),
                    packages,
                })
                .unwrap(),
            )
        };
        let (bytes, public) = index(vec![entry("apple10", &"2".repeat(64))]);
        assert_eq!(
            verify_pieced_index(&bytes, &public).unwrap().packages.len(),
            1
        );
        for bad in [
            vec![entry("m5", &"2".repeat(64))],
            vec![entry("apple10", "short")],
            vec![
                entry("apple10", &"2".repeat(64)),
                entry("apple9", &"2".repeat(64)),
            ],
        ] {
            let (bytes, public) = index(bad);
            assert!(verify_pieced_index(&bytes, &public).is_err());
        }
        // The whole-package index is a different document and can't stand in.
        let (old, public) =
            signed(br#"{"schema_version":1,"document_type":"shader-index","packages":[]}"#);
        assert!(verify_pieced_index(&old, &public).is_err());
        let piece = |name: &str, size: u64| PackageFile {
            path: format!("recordings/{}/{name}", "f".repeat(64)),
            size,
            sha256: "3".repeat(64),
        };
        let mut manifest = PiecedManifest {
            schema_version: 1,
            document_type: "shader-package-v2".into(),
            key: key.clone(),
            pipeline_count: 1,
            recording: vec![
                piece("profile.json", 10),
                piece("complete.json", 10),
                piece("recording.foz", MAX_PACKAGE + 1),
            ],
            chunks: vec![ChunkRef {
                sha256: "4".repeat(64),
                size: 100,
                files: 1,
            }],
        };
        let sign = |m: &PiecedManifest| signed(&serde_json::to_vec(m).unwrap());
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_ok());
        let mut wrong = key.clone();
        wrong.route = "venus-kosmickrisp".into();
        assert!(verify_pieced_manifest(&bytes, &wrong, &public).is_err());
        manifest.recording[2].size = MAX_OBJECT + 1;
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_err());
        manifest.recording[2].size = 10;
        manifest.recording.swap(0, 1);
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_err());
        manifest.recording.swap(0, 1);
        manifest.chunks.push(manifest.chunks[0].clone());
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_err());
    }

    #[test]
    fn chunk_files_bind_paths_counts_and_lengths() {
        // Chunks: a header, then each AIR file in order, nothing else.
        let chunk = |files: &[(&str, &[u8])], tail: &[u8]| {
            let list: Vec<_> = files
                .iter()
                .map(|(path, data)| serde_json::json!({"path":path,"size":data.len(),"sha256":format!("{:x}", Sha256::digest(data))}))
                .collect();
            let header = serde_json::to_vec(&serde_json::json!({ "files": list })).unwrap();
            let mut bytes = CHUNK_MAGIC.to_vec();
            bytes.extend(u32::try_from(header.len()).unwrap().to_le_bytes());
            bytes.extend(header);
            for (_, data) in files {
                bytes.extend(*data);
            }
            bytes.extend(tail);
            std::io::Cursor::new(bytes)
        };
        let air = format!("air/mesa_shader_cache/aa/{}", "b".repeat(62));
        let files = chunk_files(&mut chunk(&[(&air, b"AIR one")], b""), 1).unwrap();
        assert_eq!(files[0].0.size, 7);
        assert!(chunk_files(&mut chunk(&[(&air, b"AIR one")], b"x"), 1).is_err());
        assert!(chunk_files(&mut chunk(&[(&air, b"AIR one")], b""), 2).is_err());
        assert!(chunk_files(&mut chunk(&[(&air, b"a"), (&air, b"b")], b""), 2).is_err());
        let recording = format!("recordings/{}/recording.foz", "f".repeat(64));
        assert!(chunk_files(&mut chunk(&[(&recording, b"r")], b""), 1).is_err());
    }
}
