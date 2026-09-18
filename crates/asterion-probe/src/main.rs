use anyhow::{Context, Result, bail};
use asterion_core::{
    BackendCapabilities, BackendInstall, FexCapabilities, GraphicsBackend, GuestCapabilities,
    RuntimeArtifact, RuntimeCapabilities, RuntimeManifest, VulkanCapabilities, VulkanVersion,
};
use clap::{Parser, ValueEnum};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::Path,
    process::Command,
};

#[derive(Debug, Parser)]
#[command(
    name = "asterion-probe",
    version,
    about = "Probe a Linux guest for Asterion runtime capabilities"
)]
struct Cli {
    /// Pinned runtime manifest installed with the guest image.
    #[arg(
        long,
        default_value = "/usr/local/share/asterion/runtime-manifest.toml"
    )]
    manifest: std::path::PathBuf,
    /// Output encoding.
    #[arg(long, value_enum, default_value_t = OutputFormat::Toml)]
    format: OutputFormat,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Toml,
    Json,
}

fn main() -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("asterion-probe must run inside the Linux guest");
    }

    let cli = Cli::parse();
    let source = fs::read_to_string(&cli.manifest)
        .with_context(|| format!("failed to read {}", cli.manifest.display()))?;
    let manifest = RuntimeManifest::from_toml(&source)
        .with_context(|| format!("invalid runtime manifest {}", cli.manifest.display()))?;
    let capabilities = probe(&manifest);

    match cli.format {
        OutputFormat::Toml => print!("{}", toml::to_string_pretty(&capabilities)?),
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&capabilities)?),
    }
    Ok(())
}

fn probe(manifest: &RuntimeManifest) -> RuntimeCapabilities {
    let fex = probe_fex();
    let mut diagnostics = manifest
        .components
        .iter()
        .flat_map(|(name, component)| {
            verify_artifacts(&component.artifacts)
                .into_iter()
                .map(move |diagnostic| format!("component {name}: {diagnostic}"))
        })
        .collect::<Vec<_>>();
    if let Some(expected) = manifest.components.get("fex") {
        match fex.as_ref() {
            Some(observed) if observed.version.contains(&expected.version) => {}
            Some(observed) => diagnostics.push(format!(
                "component fex: expected version {}, observed {}",
                expected.version, observed.version
            )),
            None => diagnostics.push("component fex: FEXGetConfig is unavailable".to_owned()),
        }
    }

    let guest = GuestCapabilities {
        architecture: std::env::consts::ARCH.to_owned(),
        kernel_release: read_trimmed("/proc/sys/kernel/osrelease")
            .unwrap_or_else(|| "unknown".to_owned()),
        ntsync_available: fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/ntsync")
            .is_ok(),
        fex,
        diagnostics: diagnostics.clone(),
    };

    let vulkan = probe_vulkan();
    let backends = manifest
        .backends
        .iter()
        .map(|(backend, install)| {
            let capabilities = match backend {
                GraphicsBackend::NeptuneDxmt => probe_installed_backend(install, None),
                GraphicsBackend::VenusMoltenVk => {
                    let hardware_device = vulkan.as_ref().is_ok_and(|capabilities| {
                        capabilities.device_type.as_deref() != Some("VK_PHYSICAL_DEVICE_TYPE_CPU")
                    });
                    let mut probed = probe_installed_backend(install, vulkan.clone().ok());
                    if hardware_device {
                        probed.features.push("hardware-device".to_owned());
                    }
                    if let Err(diagnostic) = &vulkan {
                        probed.available = false;
                        probed.diagnostics.push(diagnostic.clone());
                    }
                    probed
                }
            };
            (*backend, capabilities)
        })
        .collect();

    RuntimeCapabilities {
        schema_version: 1,
        runtime_bundle: diagnostics.is_empty().then(|| manifest.id.clone()),
        guest: Some(guest),
        backends,
    }
}

fn probe_installed_backend(
    install: &BackendInstall,
    vulkan: Option<VulkanCapabilities>,
) -> BackendCapabilities {
    let diagnostics = verify_artifacts(&install.artifacts);
    BackendCapabilities {
        available: diagnostics.is_empty(),
        implementation_version: Some(install.implementation_version.clone()),
        vulkan,
        features: install.features.clone(),
        diagnostics,
    }
}

fn verify_artifacts(artifacts: &[RuntimeArtifact]) -> Vec<String> {
    artifacts
        .iter()
        .filter_map(|artifact| match hash_file(&artifact.path) {
            Ok(observed) if observed.eq_ignore_ascii_case(&artifact.sha256) => None,
            Ok(observed) => Some(format!(
                "artifact hash mismatch for {}: expected {}, observed {observed}",
                artifact.path.display(),
                artifact.sha256
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(format!(
                "required artifact is missing: {}",
                artifact.path.display()
            )),
            Err(error) => Some(format!(
                "cannot hash required artifact {}: {error}",
                artifact.path.display()
            )),
        })
        .collect()
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn probe_fex() -> Option<FexCapabilities> {
    let version = command_output("FEXGetConfig", &["--version"])?;
    let tso_output = command_output("FEXGetConfig", &["--tso-emulation-info"]);
    let gpr_tso_strategy = tso_output.as_deref().and_then(parse_fex_gpr_tso_strategy);
    Some(FexCapabilities {
        version: version.lines().next()?.trim().to_owned(),
        gpr_tso_strategy,
        diagnostics: tso_output.into_iter().collect(),
    })
}

fn probe_vulkan() -> Result<VulkanCapabilities, String> {
    let directory =
        tempfile::tempdir().map_err(|error| format!("cannot create probe directory: {error}"))?;
    let output_path = directory.path().join("vulkan-profile.json");
    let output = Command::new("vulkaninfo")
        .arg("--json=0")
        .arg("--output")
        .arg(&output_path)
        .output()
        .map_err(|error| format!("cannot execute vulkaninfo: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "vulkaninfo failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let source = fs::read_to_string(&output_path)
        .map_err(|error| format!("cannot read vulkaninfo profile: {error}"))?;
    parse_vulkan_profile(&source)
}

fn parse_vulkan_profile(source: &str) -> Result<VulkanCapabilities, String> {
    let document: Value = serde_json::from_str(source)
        .map_err(|error| format!("invalid Vulkan Profiles JSON: {error}"))?;
    let device = document
        .pointer("/capabilities/device")
        .ok_or_else(|| "Vulkan profile has no capabilities.device object".to_owned())?;
    let properties = device
        .pointer("/properties/VkPhysicalDeviceProperties")
        .ok_or_else(|| "Vulkan profile has no VkPhysicalDeviceProperties".to_owned())?;
    let api_version = properties
        .get("apiVersion")
        .and_then(Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
        .ok_or_else(|| "Vulkan profile has no numeric apiVersion".to_owned())?;

    let mut features = BTreeSet::new();
    collect_true_features(
        device.get("features").unwrap_or(&Value::Null),
        &mut features,
    );
    let extensions = device
        .get("extensions")
        .and_then(Value::as_object)
        .map_or_else(Vec::new, |extensions| extensions.keys().cloned().collect());

    let driver = device.pointer("/properties/VkPhysicalDeviceDriverProperties");
    Ok(VulkanCapabilities {
        api_version: decode_vulkan_version(api_version),
        device_name: string_property(properties, "deviceName"),
        device_type: string_property(properties, "deviceType"),
        driver_name: driver.and_then(|value| string_property(value, "driverName")),
        driver_info: driver.and_then(|value| string_property(value, "driverInfo")),
        features: features.into_iter().collect(),
        extensions,
    })
}

fn collect_true_features(value: &Value, features: &mut BTreeSet<String>) {
    if let Some(object) = value.as_object() {
        for (name, value) in object {
            if value.as_bool() == Some(true) {
                features.insert(name.clone());
            } else {
                collect_true_features(value, features);
            }
        }
    }
}

fn decode_vulkan_version(version: u32) -> VulkanVersion {
    let major = u16::try_from(version >> 22).unwrap_or(u16::MAX);
    let minor = u16::try_from((version >> 12) & 0x03ff).unwrap_or(u16::MAX);
    let patch = u16::try_from(version & 0x0fff).unwrap_or(u16::MAX);
    VulkanVersion::new(major, minor, patch)
}

fn string_property(value: &Value, name: &str) -> Option<String> {
    value.get(name).and_then(Value::as_str).map(str::to_owned)
}

fn parse_fex_gpr_tso_strategy(output: &str) -> Option<String> {
    let plain = strip_ansi(output);
    plain.lines().find_map(|line| {
        line.split_once("GPR memory model emulation:")
            .map(|(_, value)| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    })
}

fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut characters = input.chars();
    while let Some(character) = characters.next() {
        if character == '\u{1b}' && characters.next() == Some('[') {
            for suffix in characters.by_ref() {
                if suffix.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            output.push(character);
        }
    }
    output
}

fn command_output(program: &str, arguments: &[&str]) -> Option<String> {
    let output = Command::new(program).args(arguments).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vulkan_profiles_json() {
        let source = r#"{
          "capabilities": {"device": {
            "extensions": {"VK_EXT_robustness2": 1},
            "features": {
              "VkPhysicalDeviceVulkan12Features": {
                "timelineSemaphore": true,
                "bufferDeviceAddress": false
              }
            },
            "properties": {
              "VkPhysicalDeviceProperties": {
                "apiVersion": 4206592,
                "deviceName": "Virtio GPU",
                "deviceType": "VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU"
              },
              "VkPhysicalDeviceDriverProperties": {
                "driverName": "venus",
                "driverInfo": "Mesa test"
              }
            }
          }}
        }"#;
        let capabilities = parse_vulkan_profile(source).unwrap();
        assert_eq!(capabilities.api_version, VulkanVersion::new(1, 3, 0));
        assert_eq!(capabilities.features, ["timelineSemaphore"]);
        assert_eq!(capabilities.extensions, ["VK_EXT_robustness2"]);
        assert_eq!(capabilities.driver_name.as_deref(), Some("venus"));
    }

    #[test]
    fn parses_fex_hardware_tso_strategy() {
        let output = "\tGPR memory model emulation:           \u{1b}[32mHardware TSO\u{1b}[0m\n";
        assert_eq!(
            parse_fex_gpr_tso_strategy(output).as_deref(),
            Some("Hardware TSO")
        );
    }

    #[test]
    fn decodes_vulkan_version_number() {
        assert_eq!(
            decode_vulkan_version(4_206_592),
            VulkanVersion::new(1, 3, 0)
        );
    }

    #[test]
    fn verifies_artifact_hashes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("artifact");
        fs::write(&path, b"asterion").unwrap();
        let artifact = RuntimeArtifact {
            path,
            sha256: "b53fd2a5e757a97ced3d59c11e56f30f793b725e36a30f478d575ff41f340c0d".to_owned(),
        };
        assert!(verify_artifacts(&[artifact]).is_empty());
    }
}
