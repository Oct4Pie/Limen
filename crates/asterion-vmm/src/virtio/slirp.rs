#![allow(unsafe_code)]

use std::{
    collections::VecDeque,
    ffi::{CStr, c_char, c_int, c_void},
    ptr::NonNull,
};

use anyhow::{Context, Result, bail};

use super::net::{MAX_PACKET_SIZE, NetworkBackend};

#[repr(C)]
struct AsterionSlirp {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn asterion_slirp_new(
        send_packet: Option<unsafe extern "C" fn(*const u8, usize, *mut c_void) -> isize>,
        opaque: *mut c_void,
    ) -> *mut AsterionSlirp;
    fn asterion_slirp_free(slirp: *mut AsterionSlirp);
    fn asterion_slirp_input(slirp: *mut AsterionSlirp, packet: *const u8, length: usize) -> c_int;
    fn asterion_slirp_poll(slirp: *mut AsterionSlirp) -> c_int;
    fn asterion_slirp_version() -> *const c_char;
}

struct CallbackState {
    incoming: VecDeque<Vec<u8>>,
}

pub(super) struct SlirpNetworkBackend {
    slirp: NonNull<AsterionSlirp>,
    callbacks: Box<CallbackState>,
}

impl SlirpNetworkBackend {
    pub(super) fn new() -> Result<Self> {
        let mut callbacks = Box::new(CallbackState {
            incoming: VecDeque::new(),
        });
        let opaque = (&raw mut *callbacks).cast::<c_void>();
        let slirp = unsafe { asterion_slirp_new(Some(send_packet), opaque) };
        let slirp = NonNull::new(slirp).context("libslirp could not create a NAT stack")?;

        let version = unsafe { asterion_slirp_version() };
        if !version.is_null() {
            let version = unsafe { CStr::from_ptr(version) }.to_string_lossy();
            eprintln!("libslirp NAT enabled: version={version}, guest=10.0.2.15/24");
        }

        Ok(Self { slirp, callbacks })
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
        let status =
            unsafe { asterion_slirp_input(self.slirp.as_ptr(), frame.as_ptr(), frame.len()) };
        if status != 0 {
            bail!("libslirp rejected an Ethernet frame with errno {status}");
        }
        self.drain_packets(pending_rx)
    }

    fn poll(&mut self, pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()> {
        let status = unsafe { asterion_slirp_poll(self.slirp.as_ptr()) };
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
            asterion_slirp_free(self.slirp.as_ptr());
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
