#![allow(unsafe_code)]

use std::{
    ffi::c_void,
    ptr,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

const CALLBACKS_VERSION: i32 = 4;
const CAPSET_VENUS: u32 = 4;
const CAPSET_NEPTUNE: u32 = 7;
const VIRGL_RENDERER_VENUS: i32 = 1 << 6;
const VIRGL_RENDERER_NO_VIRGL: i32 = 1 << 7;
const VIRGL_RENDERER_RENDER_SERVER: i32 = 1 << 9;
const VIRGL_RENDERER_NEPTUNE: i32 = 1 << 15;
const MAX_CAPSET_BYTES: u32 = 64 * 1024;
const FENCE_TIMEOUT: Duration = Duration::from_secs(5);
const NATIVE_HANDLE_METAL_TEXTURE: i32 = 2;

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

#[repr(C)]
struct RendererIovec {
    base: *mut c_void,
    length: usize,
}

#[repr(C)]
struct RendererBlobArgs {
    resource_id: u32,
    context_id: u32,
    blob_memory: u32,
    blob_flags: u32,
    blob_id: u64,
    size: u64,
    iovecs: *const RendererIovec,
    iovec_count: u32,
}

#[derive(Default)]
struct CallbackState {
    legacy_fences: Mutex<Vec<u32>>,
    context_fences: Mutex<Vec<(u32, u32, u64)>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct GuestIovec {
    pub(crate) host_address: usize,
    pub(crate) length: usize,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RendererMapping {
    pub(crate) host_address: usize,
    pub(crate) length: u64,
    pub(crate) map_info: u32,
}

pub(crate) struct MetalScanoutHandle {
    handle: *mut c_void,
}

impl MetalScanoutHandle {
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.handle
    }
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
    fn virgl_renderer_context_create_with_flags(
        context_id: u32,
        context_flags: u32,
        name_length: u32,
        name: *const i8,
    ) -> i32;
    fn virgl_renderer_context_destroy(context_id: u32);
    fn virgl_renderer_submit_cmd(buffer: *mut c_void, context_id: i32, dwords: i32) -> i32;
    fn virgl_renderer_ctx_attach_resource(context_id: i32, resource_id: i32);
    fn virgl_renderer_ctx_detach_resource(context_id: i32, resource_id: i32);
    fn virgl_renderer_resource_create_blob(args: *const RendererBlobArgs) -> i32;
    fn virgl_renderer_resource_unref(resource_id: u32);
    fn virgl_renderer_resource_map(
        resource_id: u32,
        mapping: *mut *mut c_void,
        size: *mut u64,
    ) -> i32;
    fn virgl_renderer_resource_unmap(resource_id: u32) -> i32;
    fn virgl_renderer_resource_get_map_info(resource_id: u32, map_info: *mut u32) -> i32;
    fn virgl_renderer_create_fence(fence_id: i32, context_id: u32) -> i32;
    fn virgl_renderer_context_create_fence(
        context_id: u32,
        flags: u32,
        ring_index: u32,
        fence_id: u64,
    ) -> i32;
    fn virgl_renderer_poll();
    fn virgl_renderer_reset();
    fn virgl_renderer_create_handle_for_scanout(
        resource_id: u32,
        width: u32,
        height: u32,
        format: u32,
        padding: u32,
        stride: u32,
        offset: u32,
        handle: *mut *mut c_void,
    ) -> i32;
    fn virgl_renderer_release_handle_for_scanout(handle_type: i32, handle: *mut c_void);
}

extern "C" fn write_fence(cookie: *mut c_void, fence: u32) {
    if cookie.is_null() {
        return;
    }
    // SAFETY: The cookie points to the boxed callback state owned by the live
    // `VirglRenderer`. Cleanup finishes before that box is dropped.
    let state = unsafe { &*cookie.cast::<CallbackState>() };
    if let Ok(mut fences) = state.legacy_fences.lock() {
        fences.push(fence);
    }
}

extern "C" fn write_context_fence(cookie: *mut c_void, context: u32, ring: u32, fence: u64) {
    if cookie.is_null() {
        return;
    }
    // SAFETY: See `write_fence`; both callbacks use the same live cookie.
    let state = unsafe { &*cookie.cast::<CallbackState>() };
    if let Ok(mut fences) = state.context_fences.lock() {
        fences.push((context, ring, fence));
    }
}

pub(crate) struct VirglRenderer {
    cookie: *mut c_void,
    callback_state: Box<CallbackState>,
    _callbacks: Box<RendererCallbacks>,
}

#[allow(clippy::unused_self)]
impl VirglRenderer {
    pub(crate) fn initialize() -> Result<Self> {
        let callbacks = Box::new(RendererCallbacks {
            version: CALLBACKS_VERSION,
            write_fence: Some(write_fence),
            create_gl_context: None,
            destroy_gl_context: None,
            make_current: None,
            get_drm_fd: None,
            write_context_fence: Some(write_context_fence),
            get_server_fd: None,
            get_egl_display: None,
        });
        let mut callback_state = Box::<CallbackState>::default();
        let cookie = (&raw mut *callback_state).cast::<c_void>();
        let flags = VIRGL_RENDERER_VENUS
            | VIRGL_RENDERER_NEPTUNE
            | VIRGL_RENDERER_NO_VIRGL
            | VIRGL_RENDERER_RENDER_SERVER;
        // SAFETY: `callbacks` matches virglrenderer ABI version 4 and remains
        // live for this synchronous initialization. The callbacks stored by
        // virglrenderer are function pointers with static code lifetime.
        let result = unsafe { virgl_renderer_init(cookie, flags, &raw const *callbacks) };
        if result != 0 {
            bail!("virglrenderer graphics initialization failed with status {result}");
        }
        Ok(Self {
            cookie,
            callback_state,
            _callbacks: callbacks,
        })
    }

    pub(crate) fn capset(capset_id: u32, name: &str) -> Result<(u32, Vec<u8>)> {
        let mut version = 0;
        let mut size = 0;
        // SAFETY: Both pointers name valid writable u32 values.
        unsafe {
            virgl_renderer_get_cap_set(capset_id, &raw mut version, &raw mut size);
        }
        if size == 0 || size > MAX_CAPSET_BYTES {
            bail!("virglrenderer returned invalid {name} capset size {size}");
        }
        let length: usize = size
            .try_into()
            .with_context(|| format!("{name} capset size does not fit usize"))?;
        let mut bytes = vec![0_u8; length];
        // SAFETY: `bytes` has exactly the size reported for this capset and
        // remains exclusively writable for the duration of the call.
        unsafe {
            virgl_renderer_fill_caps(capset_id, version, bytes.as_mut_ptr().cast());
        }
        Ok((version, bytes))
    }

    pub(crate) fn create_context(
        &self,
        context_id: u32,
        context_flags: u32,
        name: &[u8],
    ) -> Result<()> {
        let name_length: u32 = name.len().try_into().context("context name is too long")?;
        // SAFETY: `name` remains readable for `name_length` bytes during this
        // synchronous call, and the renderer copies the name.
        let status = unsafe {
            virgl_renderer_context_create_with_flags(
                context_id,
                context_flags,
                name_length,
                name.as_ptr().cast(),
            )
        };
        renderer_status("create context", status)
    }

    pub(crate) fn destroy_context(&self, context_id: u32) {
        // SAFETY: The public renderer API accepts any context ID and ignores
        // destruction of renderer-owned state after the call returns.
        unsafe { virgl_renderer_context_destroy(context_id) };
    }

    pub(crate) fn submit(&self, context_id: u32, bytes: &[u8]) -> Result<()> {
        if !bytes.len().is_multiple_of(4) {
            bail!("renderer submission length must be a multiple of four");
        }
        let mut words = Vec::with_capacity(bytes.len() / 4);
        for chunk in bytes.as_chunks::<4>().0 {
            words.push(u32::from_le_bytes(*chunk));
        }
        let context_id: i32 = context_id.try_into().context("context ID exceeds i32")?;
        let dwords: i32 = words.len().try_into().context("submission is too large")?;
        // SAFETY: `words` is aligned, initialized, and immutable to every
        // other thread for the duration of this synchronous call.
        let status =
            unsafe { virgl_renderer_submit_cmd(words.as_mut_ptr().cast(), context_id, dwords) };
        renderer_status("submit command", status)
    }

    pub(crate) fn attach_resource(&self, context_id: u32, resource_id: u32) -> Result<()> {
        let context_id: i32 = context_id.try_into().context("context ID exceeds i32")?;
        let resource_id: i32 = resource_id.try_into().context("resource ID exceeds i32")?;
        // SAFETY: IDs have been validated and the renderer owns both objects.
        unsafe { virgl_renderer_ctx_attach_resource(context_id, resource_id) };
        Ok(())
    }

    pub(crate) fn detach_resource(&self, context_id: u32, resource_id: u32) -> Result<()> {
        let context_id: i32 = context_id.try_into().context("context ID exceeds i32")?;
        let resource_id: i32 = resource_id.try_into().context("resource ID exceeds i32")?;
        // SAFETY: IDs have been validated and the renderer owns both objects.
        unsafe { virgl_renderer_ctx_detach_resource(context_id, resource_id) };
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_blob(
        &self,
        resource_id: u32,
        context_id: u32,
        blob_memory: u32,
        blob_flags: u32,
        blob_id: u64,
        size: u64,
        guest_iovecs: &[GuestIovec],
    ) -> Result<()> {
        let iovecs: Vec<_> = guest_iovecs
            .iter()
            .map(|entry| RendererIovec {
                base: entry.host_address as *mut c_void,
                length: entry.length,
            })
            .collect();
        let iovec_count: u32 = iovecs.len().try_into().context("too many blob iovecs")?;
        let args = RendererBlobArgs {
            resource_id,
            context_id,
            blob_memory,
            blob_flags,
            blob_id,
            size,
            iovecs: iovecs.as_ptr(),
            iovec_count,
        };
        // SAFETY: The ABI layout matches virglrenderer.h and all referenced
        // iovecs remain live for this synchronous creation call.
        let status = unsafe { virgl_renderer_resource_create_blob(&raw const args) };
        renderer_status("create blob resource", status)
    }

    pub(crate) fn unref_resource(&self, resource_id: u32) {
        // SAFETY: The resource is no longer exposed by the device after this
        // call and the renderer consumes the reference synchronously.
        unsafe { virgl_renderer_resource_unref(resource_id) };
    }

    pub(crate) fn map_resource(&self, resource_id: u32) -> Result<RendererMapping> {
        let mut address = ptr::null_mut();
        let mut length = 0_u64;
        // SAFETY: Both output pointers are valid and initialized.
        let status =
            unsafe { virgl_renderer_resource_map(resource_id, &raw mut address, &raw mut length) };
        renderer_status("map blob resource", status)?;
        if address.is_null() || length == 0 {
            bail!("virglrenderer returned an empty blob mapping");
        }
        let mut map_info = 0;
        // SAFETY: `map_info` is valid writable output storage.
        let status =
            unsafe { virgl_renderer_resource_get_map_info(resource_id, &raw mut map_info) };
        if let Err(error) = renderer_status("get blob map info", status) {
            // SAFETY: Undo the successful mapping before returning the error.
            let _ = unsafe { virgl_renderer_resource_unmap(resource_id) };
            return Err(error);
        }
        Ok(RendererMapping {
            host_address: address as usize,
            length,
            map_info,
        })
    }

    pub(crate) fn unmap_resource(&self, resource_id: u32) -> Result<()> {
        // SAFETY: Device bookkeeping guarantees this resource is currently
        // mapped once through this renderer instance.
        let status = unsafe { virgl_renderer_resource_unmap(resource_id) };
        renderer_status("unmap blob resource", status)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_scanout_handle(
        &self,
        resource_id: u32,
        width: u32,
        height: u32,
        format: u32,
        padding: u32,
        stride: u32,
        offset: u32,
    ) -> Result<MetalScanoutHandle> {
        let mut handle = ptr::null_mut();
        // SAFETY: All scalar layout parameters are guest-validated and the
        // output pointer is valid writable storage. A successful returned
        // handle is released by `MetalScanoutHandle::drop`.
        let handle_type = unsafe {
            virgl_renderer_create_handle_for_scanout(
                resource_id,
                width,
                height,
                format,
                padding,
                stride,
                offset,
                &raw mut handle,
            )
        };
        if handle_type != NATIVE_HANDLE_METAL_TEXTURE || handle.is_null() {
            if handle_type != 0 && !handle.is_null() {
                // SAFETY: The renderer returned this owned handle and type.
                unsafe { virgl_renderer_release_handle_for_scanout(handle_type, handle) };
            }
            bail!("virglrenderer could not create a native Metal scanout handle");
        }
        Ok(MetalScanoutHandle { handle })
    }

    pub(crate) fn finish_fence(
        &self,
        context_id: u32,
        ring_index: u8,
        fence_id: u64,
        use_context_ring: bool,
    ) -> Result<()> {
        if use_context_ring {
            // SAFETY: The context and ring come from a validated live guest
            // context; callbacks report completion through our live cookie.
            let status = unsafe {
                virgl_renderer_context_create_fence(context_id, 1, u32::from(ring_index), fence_id)
            };
            renderer_status("create context fence", status)?;
        } else {
            let legacy_id: i32 = fence_id
                .try_into()
                .context("legacy fence ID exceeds 31 bits")?;
            // SAFETY: Callback completion is tracked through our live cookie.
            let status = unsafe { virgl_renderer_create_fence(legacy_id, context_id) };
            renderer_status("create legacy fence", status)?;
        }

        let deadline = Instant::now() + FENCE_TIMEOUT;
        loop {
            // SAFETY: Poll is serialized by the VMM coordinator thread.
            unsafe { virgl_renderer_poll() };
            let completed = if use_context_ring {
                remove_context_fence(
                    &self.callback_state.context_fences,
                    (context_id, u32::from(ring_index), fence_id),
                )?
            } else {
                let id: u32 = fence_id.try_into().context("legacy fence ID exceeds u32")?;
                remove_legacy_fence(&self.callback_state.legacy_fences, id)?
            };
            if completed {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("renderer fence {fence_id} timed out after five seconds");
            }
            thread::yield_now();
        }
    }

    pub(crate) fn reset(&self) {
        // SAFETY: The VMM has stopped exposing every renderer object before
        // resetting the one initialized renderer instance.
        unsafe { virgl_renderer_reset() };
    }
}

impl Drop for MetalScanoutHandle {
    fn drop(&mut self) {
        // SAFETY: This wrapper exclusively owns the retained handle returned
        // by virglrenderer and drops exactly once.
        unsafe {
            virgl_renderer_release_handle_for_scanout(NATIVE_HANDLE_METAL_TEXTURE, self.handle);
        }
    }
}

fn renderer_status(operation: &str, status: i32) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        bail!("virglrenderer could not {operation}: status {status}")
    }
}

fn remove_context_fence(
    fences: &Mutex<Vec<(u32, u32, u64)>>,
    expected: (u32, u32, u64),
) -> Result<bool> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer context-fence state is poisoned"))?;
    Ok(fences
        .iter()
        .position(|value| *value == expected)
        .map(|index| fences.swap_remove(index))
        .is_some())
}

fn remove_legacy_fence(fences: &Mutex<Vec<u32>>, expected: u32) -> Result<bool> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer legacy-fence state is poisoned"))?;
    Ok(fences
        .iter()
        .position(|value| *value == expected)
        .map(|index| fences.swap_remove(index))
        .is_some())
}

impl Drop for VirglRenderer {
    fn drop(&mut self) {
        // SAFETY: This cookie identifies the one successful initialization
        // owned by this wrapper. Drop executes exactly once.
        unsafe { virgl_renderer_cleanup(self.cookie) };
    }
}

pub(super) fn host_smoke() -> Result<()> {
    let renderer = VirglRenderer::initialize()?;
    println!("native Venus + Neptune renderer initialized");
    for (id, name) in [(CAPSET_VENUS, "Venus"), (CAPSET_NEPTUNE, "Neptune")] {
        let (version, capset) = VirglRenderer::capset(id, name)?;
        let digest = Sha256::digest(&capset);
        println!("{name} capset id: {id}");
        println!("{name} capset version: {version}");
        println!("{name} capset bytes: {}", capset.len());
        println!("{name} capset sha256: {digest:x}");
    }
    renderer.create_context(1, CAPSET_NEPTUNE, b"asterion-neptune-host-smoke")?;
    renderer.destroy_context(1);
    println!("Neptune render worker context lifecycle passed");
    Ok(())
}
