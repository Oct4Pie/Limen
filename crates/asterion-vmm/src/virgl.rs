#![allow(unsafe_code)]

use std::{ffi::c_void, ptr};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

const CALLBACKS_VERSION: i32 = 4;
const CAPSET_VENUS: u32 = 4;
const VIRGL_RENDERER_VENUS: i32 = 1 << 6;
const VIRGL_RENDERER_NO_VIRGL: i32 = 1 << 7;
const VIRGL_RENDERER_RENDER_SERVER: i32 = 1 << 9;
const MAX_CAPSET_BYTES: u32 = 64 * 1024;

type GlContext = *mut c_void;

#[repr(C)]
struct GlContextParameters {
    version: i32,
    shared: bool,
    major_version: i32,
    minor_version: i32,
    compatibility_context: i32,
}

#[repr(C)]
struct RendererCallbacks {
    version: i32,
    write_fence: Option<extern "C" fn(*mut c_void, u32)>,
    create_gl_context:
        Option<extern "C" fn(*mut c_void, i32, *mut GlContextParameters) -> GlContext>,
    destroy_gl_context: Option<extern "C" fn(*mut c_void, GlContext)>,
    make_current: Option<extern "C" fn(*mut c_void, i32, GlContext) -> i32>,
    get_drm_fd: Option<extern "C" fn(*mut c_void) -> i32>,
    write_context_fence: Option<extern "C" fn(*mut c_void, u32, u32, u64)>,
    get_server_fd: Option<extern "C" fn(*mut c_void, u32) -> i32>,
    get_egl_display: Option<extern "C" fn(*mut c_void) -> *mut c_void>,
}

unsafe extern "C" {
    fn virgl_renderer_init(
        cookie: *mut c_void,
        flags: i32,
        callbacks: *const RendererCallbacks,
    ) -> i32;
    fn virgl_renderer_cleanup(cookie: *mut c_void);
    fn virgl_renderer_get_cap_set(capset: u32, version: *mut u32, size: *mut u32);
    fn virgl_renderer_fill_caps(capset: u32, version: u32, caps: *mut c_void);
}

extern "C" fn write_fence(_cookie: *mut c_void, _fence: u32) {}

extern "C" fn write_context_fence(_cookie: *mut c_void, _context: u32, _ring: u32, _fence: u64) {}

pub(crate) struct VenusRenderer {
    cookie: *mut c_void,
}

impl VenusRenderer {
    pub(crate) fn initialize() -> Result<Self> {
        let callbacks = RendererCallbacks {
            version: CALLBACKS_VERSION,
            write_fence: Some(write_fence),
            create_gl_context: None,
            destroy_gl_context: None,
            make_current: None,
            get_drm_fd: None,
            write_context_fence: Some(write_context_fence),
            get_server_fd: None,
            get_egl_display: None,
        };
        let cookie = ptr::dangling_mut::<u8>().cast::<c_void>();
        let flags = VIRGL_RENDERER_VENUS | VIRGL_RENDERER_NO_VIRGL | VIRGL_RENDERER_RENDER_SERVER;
        // SAFETY: `callbacks` matches virglrenderer ABI version 4 and remains
        // live for this synchronous initialization. The callbacks stored by
        // virglrenderer are function pointers with static code lifetime.
        let result = unsafe { virgl_renderer_init(cookie, flags, &raw const callbacks) };
        if result != 0 {
            bail!("virglrenderer Venus initialization failed with status {result}");
        }
        Ok(Self { cookie })
    }

    pub(crate) fn capset() -> Result<(u32, Vec<u8>)> {
        let mut version = 0;
        let mut size = 0;
        // SAFETY: Both pointers name valid writable u32 values.
        unsafe {
            virgl_renderer_get_cap_set(CAPSET_VENUS, &raw mut version, &raw mut size);
        }
        if size == 0 || size > MAX_CAPSET_BYTES {
            bail!("virglrenderer returned invalid Venus capset size {size}");
        }
        let length: usize = size
            .try_into()
            .context("Venus capset size does not fit usize")?;
        let mut bytes = vec![0_u8; length];
        // SAFETY: `bytes` has exactly the size reported for this capset and
        // remains exclusively writable for the duration of the call.
        unsafe {
            virgl_renderer_fill_caps(CAPSET_VENUS, version, bytes.as_mut_ptr().cast());
        }
        Ok((version, bytes))
    }
}

impl Drop for VenusRenderer {
    fn drop(&mut self) {
        // SAFETY: This cookie identifies the one successful initialization
        // owned by this wrapper. Drop executes exactly once.
        unsafe { virgl_renderer_cleanup(self.cookie) };
    }
}

pub(super) fn host_smoke() -> Result<()> {
    let _renderer = VenusRenderer::initialize()?;
    let (version, capset) = VenusRenderer::capset()?;
    let digest = Sha256::digest(&capset);
    println!("native Venus renderer initialized");
    println!("capset version: {version}");
    println!("capset bytes: {}", capset.len());
    println!("capset sha256: {digest:x}");
    Ok(())
}
