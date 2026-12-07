//! A Mac app bundle per guest app, made from Limen's signed helper app.
//!
//! The copy gets the guest app's name, an id and icon, then an ad hoc
//! signature, since its `Info.plist` no longer matches the template's. The
//! bundles live in Application Support and are only remade when the
//! template, name or icon changes.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use sha2::{Digest, Sha256};

const EXECUTABLE: &str = "limen-app-helper";
const STAMP: &str = "limen-app.stamp";

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Where Home keeps the bundles: `<Application Support>/Apps`.
pub fn set_root(root: PathBuf) {
    let _ = ROOT.set(root);
}

#[must_use]
pub fn root() -> Option<&'static Path> {
    ROOT.get().map(PathBuf::as_path)
}

/// A stable folder name and bundle id suffix for a window class.
#[must_use]
pub fn slug(app_id: &str) -> String {
    let mut slug: String = app_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    let digest = Sha256::digest(app_id.as_bytes());
    let _ = write!(
        slug,
        "-{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    slug.trim_start_matches(['.', '-']).to_owned()
}

/// The guest app's name as a file name.
#[must_use]
pub fn file_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if matches!(c, '/' | ':') { '-' } else { c })
        .take(64)
        .collect();
    let name = name.trim().trim_start_matches('.').trim();
    if name.is_empty() {
        "App".to_owned()
    } else {
        name.to_owned()
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The template's `Info.plist` with this app's id and name.
///
/// # Errors
/// The template lacks the keys this replaces.
pub fn info_plist(template: &str, slug: &str, name: &str) -> Result<String, String> {
    let replace = |text: &str, key: &str, value: &str| -> Result<String, String> {
        let open = format!("<key>{key}</key>\n  <string>");
        let start = text.find(&open).ok_or(format!("template has no {key}"))? + open.len();
        let end = start + text[start..].find("</string>").ok_or("bad template")?;
        Ok(format!(
            "{}{}{}",
            &text[..start],
            xml_escape(value),
            &text[end..]
        ))
    };
    let text = replace(
        template,
        "CFBundleIdentifier",
        &format!("dev.limen.vm.app.{slug}"),
    )?;
    let text = replace(&text, "CFBundleName", name)?;
    let display = format!(
        "  <key>CFBundleDisplayName</key>\n  <string>{}</string>\n",
        xml_escape(name)
    );
    let end = text.rfind("</dict>").ok_or("bad template")?;
    Ok(format!("{}{display}{}", &text[..end], &text[end..]))
}

/// An `.icns` holding PNG images of standard sizes (`ic07` 128, `ic08`
/// 256, `ic09` 512, `ic10` 1024 points at 1x).
#[must_use]
pub fn icns(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (size, png) in images {
        let kind = match size {
            128 => b"ic07",
            256 => b"ic08",
            512 => b"ic09",
            1024 => b"ic10",
            _ => continue,
        };
        body.extend_from_slice(kind);
        body.extend_from_slice(&u32::try_from(png.len() + 8).unwrap_or(0).to_be_bytes());
        body.extend_from_slice(png);
    }
    let mut file = b"icns".to_vec();
    file.extend_from_slice(&u32::try_from(body.len() + 8).unwrap_or(0).to_be_bytes());
    file.extend_from_slice(&body);
    file
}

/// Make or reuse the bundle for one guest app and return its executable.
/// `icon` is a finished `.icns`; without one the template's icon stays.
///
/// # Errors
/// Copying or signing failed.
pub fn ensure(
    root: &Path,
    template: &Path,
    app_id: &str,
    name: &str,
    icon: Option<&[u8]>,
) -> Result<PathBuf, String> {
    let error = |what: &str, error: std::io::Error| format!("{what}: {error}");
    let slug = slug(app_id);
    let name = file_name(name);
    let folder = root.join(&slug);
    let bundle = folder.join(format!("{name}.app"));
    let executable = bundle.join("Contents/MacOS").join(EXECUTABLE);
    let template_binary = std::fs::read(template.join("Contents/MacOS").join(EXECUTABLE))
        .map_err(|e| error("read the app template", e))?;
    let template_plist = std::fs::read_to_string(template.join("Contents/Info.plist"))
        .map_err(|e| error("read the app template", e))?;
    let mut hasher = Sha256::new();
    hasher.update(&template_binary);
    hasher.update(template_plist.as_bytes());
    hasher.update(name.as_bytes());
    hasher.update(icon.unwrap_or_default());
    let stamp: String = hasher
        .finalize()
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        });
    let stamp_path = bundle.join("Contents/Resources").join(STAMP);
    if std::fs::read_to_string(&stamp_path).is_ok_and(|current| current == stamp)
        && executable.is_file()
    {
        // The stamp's time is when the app was last used; see `prune`.
        let _ = std::fs::File::options()
            .write(true)
            .open(&stamp_path)
            .and_then(|file| file.set_modified(std::time::SystemTime::now()));
        return Ok(executable);
    }
    // Start clean: an older name or template leaves nothing behind.
    if folder.exists() {
        if let Ok(entries) = std::fs::read_dir(&folder) {
            entries
                .flatten()
                .for_each(|entry| unregister(&entry.path()));
        }
        std::fs::remove_dir_all(&folder).map_err(|e| error("remove the old app", e))?;
    }
    let staging = root.join(format!(".{slug}.new"));
    let _ = std::fs::remove_dir_all(&staging);
    let staged = staging.join(format!("{name}.app"));
    std::fs::create_dir_all(staged.join("Contents/MacOS"))
        .and_then(|()| std::fs::create_dir_all(staged.join("Contents/Resources")))
        .map_err(|e| error("make the app folder", e))?;
    std::fs::copy(
        template.join("Contents/MacOS").join(EXECUTABLE),
        staged.join("Contents/MacOS").join(EXECUTABLE),
    )
    .map_err(|e| error("copy the app template", e))?;
    std::fs::write(
        staged.join("Contents/Info.plist"),
        info_plist(&template_plist, &slug, &name)?,
    )
    .map_err(|e| error("write Info.plist", e))?;
    let icon_path = staged.join("Contents/Resources/AppIcon.icns");
    match icon {
        Some(icon) => std::fs::write(&icon_path, icon),
        None => {
            std::fs::copy(template.join("Contents/Resources/AppIcon.icns"), &icon_path).map(|_| ())
        }
    }
    .map_err(|e| error("write the app icon", e))?;
    std::fs::write(staged.join("Contents/Resources").join(STAMP), &stamp)
        .map_err(|e| error("write the app stamp", e))?;
    sign(&staged)?;
    std::fs::rename(&staging, &folder).map_err(|e| error("move the app into place", e))?;
    register(&bundle);
    Ok(executable)
}

/// Apps unused this long are removed when Home starts.
pub const UNUSED_FOR: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 60 * 60);

/// Remove apps not used within `unused_for`, and unfinished copies. Reads
/// one stamp per app. Returns the removed app folders.
#[must_use]
pub fn prune(
    root: &Path,
    now: std::time::SystemTime,
    unused_for: std::time::Duration,
) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let folder = entry.path();
        let unfinished = entry.file_name().to_string_lossy().starts_with('.');
        let bundles: Vec<PathBuf> = std::fs::read_dir(&folder)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|extension| extension == "app"))
                    .collect()
            })
            .unwrap_or_default();
        let used = bundles
            .iter()
            .filter_map(|bundle| {
                std::fs::metadata(bundle.join("Contents/Resources").join(STAMP))
                    .and_then(|metadata| metadata.modified())
                    .ok()
            })
            .max();
        let stale =
            used.is_none_or(|used| now.duration_since(used).is_ok_and(|age| age > unused_for));
        if !(unfinished || stale) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        for bundle in &bundles {
            unregister(bundle);
        }
        if std::fs::remove_dir_all(&folder).is_ok() {
            removed.push(folder);
        }
    }
    removed
}

#[cfg(target_os = "macos")]
fn unregister(bundle: &Path) {
    const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
    let _ = std::process::Command::new(LSREGISTER)
        .arg("-u")
        .arg(bundle)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(not(target_os = "macos"))]
fn unregister(_bundle: &Path) {}

/// Ad hoc: the copy's `Info.plist` differs from the signed template's.
fn sign(bundle: &Path) -> Result<(), String> {
    let output = std::process::Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--options", "runtime"])
        .arg(bundle)
        .output()
        .map_err(|error| format!("codesign: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "codesign: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Tell Launch Services about a new or changed bundle so the Dock and
/// Cmd-Tab show its current name and icon.
#[cfg(target_os = "macos")]
fn register(bundle: &Path) {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            length: isize,
            directory: bool,
        ) -> *const c_void;
        fn LSRegisterURL(url: *const c_void, update: bool) -> i32;
        fn CFRelease(object: *const c_void);
    }
    let path = bundle.as_os_str().as_bytes();
    let Ok(length) = isize::try_from(path.len()) else {
        return;
    };
    unsafe {
        let url =
            CFURLCreateFromFileSystemRepresentation(std::ptr::null(), path.as_ptr(), length, true);
        if !url.is_null() {
            LSRegisterURL(url, true);
            CFRelease(url);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn register(_bundle: &Path) {}

/// PNG renderings of a PNG or SVG icon at the `.icns` sizes Home writes.
#[cfg(target_os = "macos")]
#[must_use]
pub fn render_icon(data: &[u8]) -> Option<Vec<(u32, Vec<u8>)>> {
    use objc2::AnyThread;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace,
        NSGraphicsContext, NSImage,
    };
    use objc2_foundation::{NSData, NSDictionary, NSPoint, NSRect, NSSize};

    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(data))?;
    let mut images = Vec::new();
    for size in [256_u32, 512] {
        let pixels = isize::try_from(size).ok()?;
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                pixels,
                pixels,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }?;
        let points = f64::from(size);
        bitmap.setSize(NSSize::new(points, points));
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        // Guest icons are usually smaller; leave the Mac's icon margin.
        let inset = points * 0.1;
        image.drawInRect_fromRect_operation_fraction(
            NSRect::new(
                NSPoint::new(inset, inset),
                NSSize::new(points - 2.0 * inset, points - 2.0 * inset),
            ),
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
        );
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let png = unsafe {
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }?;
        images.push((size, png.to_vec()));
    }
    Some(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str = include_str!("../../../config/macos/LimenAppHelper-Info.plist");

    #[test]
    fn slugs_are_stable_and_safe() {
        assert_eq!(slug("notepad.exe"), slug("notepad.exe"));
        assert_ne!(slug("Foot"), slug("foot"));
        assert!(slug("a/b c").starts_with("a-b-c-"));
        assert_eq!(file_name(" ../x:y "), "-x-y");
        assert_eq!(file_name(""), "App");
    }

    #[test]
    fn info_plist_names_the_app() {
        let plist = info_plist(TEMPLATE, "notepad.exe-1234", "Notepad & <Co>").unwrap();
        assert!(plist.contains("<string>dev.limen.vm.app.notepad.exe-1234</string>"));
        assert!(
            plist.contains("<key>CFBundleName</key>\n  <string>Notepad &amp; &lt;Co&gt;</string>")
        );
        assert!(plist.contains("<key>CFBundleDisplayName</key>"));
        assert!(plist.trim_end().ends_with("</plist>"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundles_are_made_once_and_replaced_on_rename() {
        let temp = tempfile::tempdir().unwrap();
        let template = temp.path().join("Limen App.app");
        std::fs::create_dir_all(template.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(template.join("Contents/Resources")).unwrap();
        std::fs::write(template.join("Contents/Info.plist"), TEMPLATE).unwrap();
        std::fs::copy(
            "/usr/bin/true",
            template.join("Contents/MacOS").join(EXECUTABLE),
        )
        .unwrap();
        std::fs::write(template.join("Contents/Resources/AppIcon.icns"), icns(&[])).unwrap();
        let root = temp.path().join("Apps");
        std::fs::create_dir_all(&root).unwrap();
        let first = ensure(&root, &template, "notepad.exe", "Notepad", None).unwrap();
        assert!(first.ends_with("Notepad.app/Contents/MacOS/limen-app-helper"));
        let signed = std::fs::metadata(&first).unwrap().modified().unwrap();
        assert_eq!(
            ensure(&root, &template, "notepad.exe", "Notepad", None).unwrap(),
            first
        );
        assert_eq!(
            std::fs::metadata(&first).unwrap().modified().unwrap(),
            signed
        );
        let renamed = ensure(&root, &template, "notepad.exe", "Editor", Some(&icns(&[]))).unwrap();
        assert!(renamed.ends_with("Editor.app/Contents/MacOS/limen-app-helper"));
        assert!(!first.exists());
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(
                renamed
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap(),
            )
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn svg_and_png_icons_render_at_icns_sizes() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><circle cx="24" cy="24" r="20" fill="red"/></svg>"#;
        let images = render_icon(svg).unwrap();
        assert_eq!(
            images.iter().map(|(size, _)| *size).collect::<Vec<_>>(),
            [256, 512]
        );
        assert!(images.iter().all(|(_, png)| png.starts_with(b"\x89PNG")));
        // A PNG made from the SVG renders again.
        assert!(render_icon(&images[0].1).is_some());
        assert!(render_icon(b"not an image").is_none());
    }

    #[test]
    fn unused_and_unfinished_apps_are_pruned() {
        use std::time::{Duration, SystemTime};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let app = |folder: &str, age_days: Option<u64>| {
            let resources = root.join(folder).join("App.app/Contents/Resources");
            std::fs::create_dir_all(&resources).unwrap();
            if let Some(days) = age_days {
                let stamp = std::fs::File::create(resources.join(STAMP)).unwrap();
                stamp
                    .set_modified(SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60))
                    .unwrap();
            }
        };
        app("recent-1", Some(2));
        app("old-2", Some(31));
        app("unstamped-3", None);
        app(".copying-4.new", Some(0));
        std::fs::write(root.join("stray-file"), b"").unwrap();
        let mut removed: Vec<String> = prune(root, SystemTime::now(), UNUSED_FOR)
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        removed.sort();
        assert_eq!(removed, [".copying-4.new", "old-2", "unstamped-3"]);
        assert!(root.join("recent-1").is_dir());
        assert!(root.join("stray-file").is_file());
    }

    #[test]
    fn icns_lists_its_images() {
        let file = icns(&[(256, vec![1, 2, 3]), (77, vec![9])]);
        assert_eq!(&file[..4], b"icns");
        assert_eq!(u32::from_be_bytes(file[4..8].try_into().unwrap()), 19);
        assert_eq!(&file[8..12], b"ic08");
        assert_eq!(u32::from_be_bytes(file[12..16].try_into().unwrap()), 11);
    }
}
