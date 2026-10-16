#![allow(unsafe_code)]

use std::{
    collections::VecDeque,
    ffi::{CStr, c_char, c_int, c_void},
    ptr::NonNull,
};

use anyhow::{Context, Result, bail};

use super::net::{MAX_PACKET_SIZE, NetworkBackend};

#[repr(C)]
struct LimenSlirp {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn limen_slirp_new(
        send_packet: Option<unsafe extern "C" fn(*const u8, usize, *mut c_void) -> isize>,
        opaque: *mut c_void,
    ) -> *mut LimenSlirp;
    fn limen_slirp_free(slirp: *mut LimenSlirp);
    fn limen_slirp_input(slirp: *mut LimenSlirp, packet: *const u8, length: usize) -> c_int;
    fn limen_slirp_poll(slirp: *mut LimenSlirp) -> c_int;
    fn limen_slirp_version() -> *const c_char;
    fn limen_slirp_forward_ssh(slirp: *mut LimenSlirp, port: u16) -> c_int;
}

struct CallbackState {
    incoming: VecDeque<Vec<u8>>,
}

pub(super) struct SlirpNetworkBackend {
    slirp: NonNull<LimenSlirp>,
    callbacks: Box<CallbackState>,
}

impl SlirpNetworkBackend {
    pub(super) fn new(ssh_port: Option<u16>) -> Result<Self> {
        let mut callbacks = Box::new(CallbackState {
            incoming: VecDeque::new(),
        });
        let opaque = (&raw mut *callbacks).cast::<c_void>();
        let slirp = unsafe { limen_slirp_new(Some(send_packet), opaque) };
        let slirp = NonNull::new(slirp).context("libslirp could not create a NAT stack")?;

        let version = unsafe { limen_slirp_version() };
        if !version.is_null() {
            let version = unsafe { CStr::from_ptr(version) }.to_string_lossy();
            eprintln!("libslirp NAT enabled: version={version}, guest=10.0.2.15/24");
        }

        let backend = Self { slirp, callbacks };
        if let Some(port) = ssh_port {
            let status = unsafe { limen_slirp_forward_ssh(backend.slirp.as_ptr(), port) };
            if status != 0 {
                return Err(std::io::Error::from_raw_os_error(status)).with_context(|| {
                    format!("cannot forward SSH on 127.0.0.1:{port}; close the other listener and restart Linux")
                });
            }
            eprintln!("SSH forwarding: 127.0.0.1:{port} -> 10.0.2.15:22 (TCP)");
        }
        Ok(backend)
    }

    fn drain_packets(&mut self, pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        while let Some(frame) = self.callbacks.incoming.pop_front() {
            if frame.len() > MAX_PACKET_SIZE {
                bail!("libslirp produced an oversized Ethernet frame");
            }
            pending_rx.push_back(frame);
        }
        Ok(())
    }
}

impl NetworkBackend for SlirpNetworkBackend {
    fn transmit(&mut self, frame: &[u8], pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        let status = unsafe { limen_slirp_input(self.slirp.as_ptr(), frame.as_ptr(), frame.len()) };
        if status != 0 {
            bail!("libslirp rejected an Ethernet frame with errno {status}");
        }
        self.drain_packets(pending_rx)
    }

    fn poll(&mut self, pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        let status = unsafe { limen_slirp_poll(self.slirp.as_ptr()) };
        if status != 0 {
            return Err(std::io::Error::from_raw_os_error(status))
                .context("polling libslirp sockets failed");
        }
        self.drain_packets(pending_rx)
    }
}

impl Drop for SlirpNetworkBackend {
    fn drop(&mut self) {
        unsafe {
            limen_slirp_free(self.slirp.as_ptr());
        }
    }
}

unsafe extern "C" fn send_packet(data: *const u8, length: usize, opaque: *mut c_void) -> isize {
    if data.is_null() || opaque.is_null() || length > MAX_PACKET_SIZE {
        return -1;
    }
    let state = unsafe { &mut *opaque.cast::<CallbackState>() };
    let bytes = unsafe { std::slice::from_raw_parts(data, length) };
    state.incoming.push_back(bytes.to_vec());
    isize::try_from(length).unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpListener};

    #[test]
    fn ssh_is_loopback_only_and_busy_port_is_an_error() {
        let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        assert!(SlirpNetworkBackend::new(Some(port)).is_err());
        drop(reservation);
        let backend = SlirpNetworkBackend::new(Some(port)).unwrap();
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err());
        // An INADDR_ANY listener would also occupy the Mac's other addresses.
        let route = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        route.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).unwrap();
        let address = route.local_addr().unwrap().ip();
        if !address.is_loopback() && !address.is_unspecified() {
            let other = TcpListener::bind((address, port)).unwrap();
            drop(other);
            assert!(
                std::net::TcpStream::connect_timeout(
                    &std::net::SocketAddr::new(address, port),
                    std::time::Duration::from_millis(200)
                )
                .is_err()
            );
        }
        drop(backend);
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    }
}
