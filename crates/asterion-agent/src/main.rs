use anyhow::{Context, Result, bail};
use asterion_core::RuntimeCapabilities;
use asterion_protocol::{
    Message, PROTOCOL_VERSION, RemoteError, Request, RequestCommand, Response, ResponseBody,
    ResponsePayload, read_message, write_message,
};
use clap::Parser;
use std::{
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Parser)]
#[command(
    name = "asterion-agent",
    version,
    about = "Asterion Linux guest control agent"
)]
struct Cli {
    /// Capability probe executable installed in the guest.
    #[arg(long, default_value = "/usr/local/bin/asterion-probe")]
    probe: PathBuf,
    /// Pinned runtime manifest installed in the guest.
    #[arg(
        long,
        default_value = "/usr/local/share/asterion/runtime-manifest.toml"
    )]
    manifest: PathBuf,
}

trait CapabilitySource {
    fn load(&mut self) -> Result<RuntimeCapabilities, String>;
}

struct CommandCapabilitySource {
    probe: PathBuf,
    manifest: PathBuf,
}

impl CapabilitySource for CommandCapabilitySource {
    fn load(&mut self) -> Result<RuntimeCapabilities, String> {
        let output = Command::new(&self.probe)
            .arg("--manifest")
            .arg(&self.manifest)
            .arg("--format")
            .arg("json")
            .output()
            .map_err(|error| format!("cannot execute {}: {error}", self.probe.display()))?;
        if !output.status.success() {
            return Err(format!(
                "capability probe exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("capability probe returned invalid JSON: {error}"))
    }
}

#[derive(Default)]
struct AgentSession {
    handshake_complete: bool,
    capabilities: Option<RuntimeCapabilities>,
    shutdown_requested: bool,
}

impl AgentSession {
    fn handle(&mut self, request: &Request, source: &mut impl CapabilitySource) -> Response {
        let id = request.id;
        let body = match &request.command {
            RequestCommand::Hello {
                host_version: _,
                minimum_protocol,
                maximum_protocol,
            } => {
                if minimum_protocol > maximum_protocol
                    || !(*minimum_protocol..=*maximum_protocol).contains(&PROTOCOL_VERSION)
                {
                    error(
                        "incompatible-protocol",
                        format!(
                            "host accepts protocol {minimum_protocol}..={maximum_protocol}; agent requires {PROTOCOL_VERSION}"
                        ),
                        false,
                    )
                } else {
                    self.handshake_complete = true;
                    success(ResponsePayload::Hello {
                        agent_version: env!("CARGO_PKG_VERSION").to_owned(),
                        protocol_version: PROTOCOL_VERSION,
                    })
                }
            }
            RequestCommand::GetCapabilities if !self.handshake_complete => error(
                "handshake-required",
                "send hello before requesting guest capabilities".to_owned(),
                false,
            ),
            RequestCommand::GetCapabilities => {
                let capabilities = match self.capabilities.clone() {
                    Some(capabilities) => Ok(capabilities),
                    None => source.load().inspect(|capabilities| {
                        self.capabilities = Some(capabilities.clone());
                    }),
                };
                match capabilities {
                    Ok(capabilities) => success(ResponsePayload::Capabilities {
                        capabilities: Box::new(capabilities),
                    }),
                    Err(message) => error("probe-failed", message, true),
                }
            }
            RequestCommand::Shutdown if !self.handshake_complete => error(
                "handshake-required",
                "send hello before requesting guest shutdown".to_owned(),
                false,
            ),
            RequestCommand::Shutdown => {
                self.shutdown_requested = true;
                success(ResponsePayload::ShutdownAccepted)
            }
            RequestCommand::Ping { nonce } => success(ResponsePayload::Pong { nonce: *nonce }),
        };
        Response { id, body }
    }
}

fn main() -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("asterion-agent must run inside the Linux guest");
    }

    let cli = Cli::parse();
    ensure_absolute(&cli.probe, "probe")?;
    ensure_absolute(&cli.manifest, "manifest")?;

    let mut source = CommandCapabilitySource {
        probe: cli.probe,
        manifest: cli.manifest,
    };
    let mut session = AgentSession::default();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());

    serve(&mut reader, &mut writer, &mut session, &mut source)?;
    if session.shutdown_requested {
        let status = Command::new("/sbin/poweroff")
            .status()
            .context("failed to execute /sbin/poweroff")?;
        if !status.success() {
            bail!("/sbin/poweroff exited with {status}");
        }
    }
    Ok(())
}

fn serve(
    reader: &mut impl Read,
    writer: &mut impl Write,
    session: &mut AgentSession,
    source: &mut impl CapabilitySource,
) -> Result<()> {
    while let Some(message) = read_message(reader).context("failed to read host request")? {
        let Message::Request(request) = message else {
            bail!("guest agent received a response from the host");
        };
        let response = Message::Response(session.handle(&request, source));
        write_message(writer, &response).context("failed to write guest response")?;
        if session.shutdown_requested {
            break;
        }
    }
    Ok(())
}

fn ensure_absolute(path: &Path, name: &str) -> Result<()> {
    if !path.is_absolute() {
        bail!("{name} path must be absolute: {}", path.display());
    }
    Ok(())
}

fn success(payload: ResponsePayload) -> ResponseBody {
    ResponseBody::Success { payload }
}

fn error(code: &str, message: String, retryable: bool) -> ResponseBody {
    ResponseBody::Error {
        error: RemoteError {
            code: code.to_owned(),
            message,
            retryable,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, io::Cursor};

    struct FakeSource {
        calls: usize,
    }

    impl CapabilitySource for FakeSource {
        fn load(&mut self) -> Result<RuntimeCapabilities, String> {
            self.calls += 1;
            Ok(RuntimeCapabilities {
                schema_version: 1,
                runtime_bundle: Some("test".to_owned()),
                guest: None,
                backends: BTreeMap::new(),
            })
        }
    }

    fn request(id: u64, command: RequestCommand) -> Request {
        Request { id, command }
    }

    #[test]
    fn requires_handshake_before_probe() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let response = session.handle(&request(1, RequestCommand::GetCapabilities), &mut source);
        let ResponseBody::Error { error } = response.body else {
            panic!("expected an error response");
        };
        assert_eq!(error.code, "handshake-required");
        assert_eq!(source.calls, 0);
    }

    #[test]
    fn negotiates_and_caches_capabilities() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let hello = RequestCommand::Hello {
            host_version: "test-host".to_owned(),
            minimum_protocol: PROTOCOL_VERSION,
            maximum_protocol: PROTOCOL_VERSION,
        };
        let response = session.handle(&request(1, hello), &mut source);
        assert!(matches!(response.body, ResponseBody::Success { .. }));

        for id in [2, 3] {
            let response =
                session.handle(&request(id, RequestCommand::GetCapabilities), &mut source);
            assert!(matches!(response.body, ResponseBody::Success { .. }));
        }
        assert_eq!(source.calls, 1);
    }

    #[test]
    fn rejects_incompatible_protocol_ranges() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let response = session.handle(
            &request(
                1,
                RequestCommand::Hello {
                    host_version: "future".to_owned(),
                    minimum_protocol: PROTOCOL_VERSION + 1,
                    maximum_protocol: PROTOCOL_VERSION + 3,
                },
            ),
            &mut source,
        );
        let ResponseBody::Error { error } = response.body else {
            panic!("expected an error response");
        };
        assert_eq!(error.code, "incompatible-protocol");
    }

    #[test]
    fn ping_does_not_require_a_handshake() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let response = session.handle(&request(7, RequestCommand::Ping { nonce: 99 }), &mut source);
        assert!(matches!(
            response.body,
            ResponseBody::Success {
                payload: ResponsePayload::Pong { nonce: 99 }
            }
        ));
    }

    #[test]
    fn shutdown_requires_handshake_and_sets_session_state() {
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        let response = session.handle(&request(1, RequestCommand::Shutdown), &mut source);
        assert!(matches!(response.body, ResponseBody::Error { .. }));
        assert!(!session.shutdown_requested);

        let hello = RequestCommand::Hello {
            host_version: "test-host".to_owned(),
            minimum_protocol: PROTOCOL_VERSION,
            maximum_protocol: PROTOCOL_VERSION,
        };
        session.handle(&request(2, hello), &mut source);
        let response = session.handle(&request(3, RequestCommand::Shutdown), &mut source);
        assert!(matches!(
            response.body,
            ResponseBody::Success {
                payload: ResponsePayload::ShutdownAccepted
            }
        ));
        assert!(session.shutdown_requested);
    }

    #[test]
    fn serves_a_framed_session_end_to_end() {
        let mut input = Vec::new();
        for request in [
            request(
                1,
                RequestCommand::Hello {
                    host_version: "test-host".to_owned(),
                    minimum_protocol: PROTOCOL_VERSION,
                    maximum_protocol: PROTOCOL_VERSION,
                },
            ),
            request(2, RequestCommand::GetCapabilities),
            request(3, RequestCommand::Ping { nonce: 88 }),
        ] {
            write_message(&mut input, &Message::Request(request)).unwrap();
        }

        let mut output = Vec::new();
        let mut session = AgentSession::default();
        let mut source = FakeSource { calls: 0 };
        serve(
            &mut Cursor::new(input),
            &mut output,
            &mut session,
            &mut source,
        )
        .unwrap();

        let mut responses = Cursor::new(output);
        for expected_id in [1, 2, 3] {
            let Some(Message::Response(response)) = read_message(&mut responses).unwrap() else {
                panic!("expected response {expected_id}");
            };
            assert_eq!(response.id, expected_id);
            assert!(matches!(response.body, ResponseBody::Success { .. }));
        }
        assert!(read_message(&mut responses).unwrap().is_none());
        assert_eq!(source.calls, 1);
    }
}
