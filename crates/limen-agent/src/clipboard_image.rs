//! PNG clipboard images between the guest's Wayland clipboard and the Mac.
//!
//! A `wl-paste --watch` child counts clipboard changes, so the guest image
//! is read only after a change, not on every host poll.

use base64::Engine as _;
use limen_protocol::{CLIPBOARD_IMAGE_CHUNK_BYTES, ClipboardImageInfo, MAX_CLIPBOARD_IMAGE_BYTES};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

const SESSION: &str = "XDG_RUNTIME_DIR=/run/user/1000 WAYLAND_DISPLAY=wayland-0";
const PNG: &str = "image/png";

fn as_user(script: &str, timeout: bool) -> Command {
    let mut command = if timeout {
        let mut command = Command::new("timeout");
        command.args(["-k", "1", "5", "su"]);
        command
    } else {
        Command::new("su")
    };
    command.args([
        "-s",
        "/bin/sh",
        "limen",
        "-c",
        &format!("{SESSION} {script}"),
    ]);
    command.stderr(Stdio::null());
    command
}

#[must_use]
pub fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// Whether offered MIME types mean "an image and no plain text".
#[must_use]
pub fn image_only(types: &str) -> bool {
    let mut image = false;
    for line in types.lines().map(str::trim) {
        if line == PNG {
            image = true;
        } else if line.starts_with("text/plain") || line == "UTF8_STRING" || line == "STRING" {
            return false;
        }
    }
    image
}

#[derive(Default)]
pub struct ClipboardImages {
    generation: Arc<AtomicU64>,
    watching: bool,
    checked: u64,
    current: Option<(String, Vec<u8>)>,
    incoming: Option<(String, u64, Vec<u8>)>,
}

impl ClipboardImages {
    /// Count clipboard changes from now on.
    pub fn start(&mut self) {
        if self.watching {
            return;
        }
        self.watching = true;
        let generation = Arc::clone(&self.generation);
        std::thread::spawn(move || {
            loop {
                if let Ok(mut child) = as_user("exec wl-paste --watch echo", false)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .spawn()
                {
                    if let Some(stdout) = child.stdout.take() {
                        for _ in BufReader::new(stdout).lines() {
                            generation.fetch_add(1, Ordering::AcqRel);
                        }
                    }
                    let _ = child.wait();
                }
                // The compositor may not be up yet, or restarted.
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }

    /// The image on the guest clipboard, read again only after a change.
    pub fn current(&mut self) -> Option<ClipboardImageInfo> {
        let generation = self.generation.load(Ordering::Acquire);
        if generation != self.checked {
            self.checked = generation;
            self.current = read_image();
        }
        self.current
            .as_ref()
            .map(|(sha256, bytes)| ClipboardImageInfo {
                bytes: bytes.len() as u64,
                sha256: sha256.clone(),
            })
    }

    /// # Errors
    /// The image changed or the offset is past its end.
    pub fn chunk(&self, sha256: &str, offset: u64) -> Result<String, String> {
        let Some((current, bytes)) = &self.current else {
            return Err("the guest clipboard has no image".to_owned());
        };
        if current != sha256 {
            return Err("the guest clipboard image changed".to_owned());
        }
        let start = usize::try_from(offset)
            .ok()
            .filter(|start| *start < bytes.len())
            .ok_or("clipboard image offset is out of range")?;
        let end = (start + CLIPBOARD_IMAGE_CHUNK_BYTES).min(bytes.len());
        Ok(base64::engine::general_purpose::STANDARD.encode(&bytes[start..end]))
    }

    /// Take one chunk of a Mac image; the last one goes on the guest clipboard.
    ///
    /// # Errors
    /// Out-of-order, oversized or corrupt chunks, or a failed `wl-copy`.
    pub fn receive(
        &mut self,
        sha256: &str,
        total: u64,
        offset: u64,
        data: &str,
    ) -> Result<bool, String> {
        if total == 0 || total > MAX_CLIPBOARD_IMAGE_BYTES {
            return Err("Mac clipboard image is too large".to_owned());
        }
        let chunk = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|_| "clipboard image chunk is not base64".to_owned())?;
        if chunk.is_empty() || chunk.len() > CLIPBOARD_IMAGE_CHUNK_BYTES {
            return Err("clipboard image chunk has the wrong size".to_owned());
        }
        if offset == 0 {
            self.incoming = Some((sha256.to_owned(), total, Vec::new()));
        }
        let Some((expected, expected_total, buffer)) = self.incoming.as_mut() else {
            return Err("clipboard image chunk arrived out of order".to_owned());
        };
        if expected != sha256 || *expected_total != total || buffer.len() as u64 != offset {
            self.incoming = None;
            return Err("clipboard image chunk arrived out of order".to_owned());
        }
        buffer.extend_from_slice(&chunk);
        if (buffer.len() as u64) < total {
            return Ok(false);
        }
        let (sha, _, bytes) = self.incoming.take().expect("checked above");
        if bytes.len() as u64 != total || self::sha256(&bytes) != sha {
            return Err("clipboard image does not match its checksum".to_owned());
        }
        write_image(&bytes)?;
        // The watcher will report this change; it reads back the same image.
        self.current = Some((sha, bytes));
        Ok(true)
    }
}

fn read_image() -> Option<(String, Vec<u8>)> {
    let types = as_user("wl-paste --list-types", true).output().ok()?;
    if !types.status.success() || !image_only(&String::from_utf8_lossy(&types.stdout)) {
        return None;
    }
    let mut child = as_user("wl-paste --no-newline --type image/png", true)
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()?
        .take(MAX_CLIPBOARD_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let status = child.wait().ok()?;
    if !status.success() || bytes.is_empty() || bytes.len() as u64 > MAX_CLIPBOARD_IMAGE_BYTES {
        return None;
    }
    Some((sha256(&bytes), bytes))
}

fn write_image(bytes: &[u8]) -> Result<(), String> {
    let mut child = as_user("wl-copy --type image/png", true)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start guest clipboard writer: {error}"))?;
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(bytes)
        .map_err(|error| format!("could not send guest clipboard image: {error}"))?;
    let status = child
        .wait()
        .map_err(|error| format!("could not finish guest clipboard write: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("guest clipboard is unavailable".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_image_without_plain_text_counts() {
        assert!(image_only("image/png\nimage/bmp\n"));
        assert!(!image_only(
            "text/html\ntext/plain;charset=utf-8\nimage/png\n"
        ));
        assert!(!image_only("UTF8_STRING\n"));
        assert!(!image_only("image/jpeg\n"));
    }

    #[test]
    fn chunks_are_served_in_order_and_checked() {
        #[allow(clippy::cast_possible_truncation)] // Below 251.
        let bytes: Vec<u8> = (0..CLIPBOARD_IMAGE_CHUNK_BYTES + 10)
            .map(|i| (i % 251) as u8)
            .collect();
        let sha = sha256(&bytes);
        let mut images = ClipboardImages {
            current: Some((sha.clone(), bytes.clone())),
            ..ClipboardImages::default()
        };
        let first = images.chunk(&sha, 0).unwrap();
        let second = images
            .chunk(&sha, CLIPBOARD_IMAGE_CHUNK_BYTES as u64)
            .unwrap();
        let engine = base64::engine::general_purpose::STANDARD;
        let mut joined = engine.decode(&first).unwrap();
        joined.extend(engine.decode(&second).unwrap());
        assert_eq!(joined, bytes);
        assert!(images.chunk(&sha, bytes.len() as u64).is_err());
        assert!(images.chunk("other", 0).is_err());

        // Receiving rejects a gap without publishing anything.
        let total = bytes.len() as u64;
        assert!(!images.receive(&sha, total, 0, &first).unwrap());
        assert!(images.receive(&sha, total, 1, &second).is_err());
        assert!(
            images
                .receive(&sha, total, CLIPBOARD_IMAGE_CHUNK_BYTES as u64, &second)
                .is_err()
        );
    }
}
