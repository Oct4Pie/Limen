#![allow(unsafe_code)]

use std::{
    collections::BTreeMap,
    ffi::c_void,
    ptr,
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

const CALLBACKS_VERSION: i32 = 4;
const CAPSET_VIRGL: u32 = 1;
const CAPSET_VIRGL2: u32 = 2;
const CAPSET_VENUS: u32 = 4;
const CAPSET_NEPTUNE: u32 = 7;
const VIRGL_RENDERER_THREAD_SYNC: i32 = 1 << 1;
const VIRGL_RENDERER_USE_SURFACELESS: i32 = 1 << 3;
const VIRGL_RENDERER_USE_GLES: i32 = 1 << 4;
const VIRGL_RENDERER_USE_EXTERNAL_BLOB: i32 = 1 << 5;
const VIRGL_RENDERER_VENUS: i32 = 1 << 6;
const VIRGL_RENDERER_ASYNC_FENCE_CB: i32 = 1 << 8;
const VIRGL_RENDERER_RENDER_SERVER: i32 = 1 << 9;
const VIRGL_RENDERER_NATIVE_SHARE_TEXTURE: i32 = 1 << 12;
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

type EglDisplay = *mut c_void;
type EglConfig = *mut c_void;
type EglSurface = *mut c_void;
type EglContext = *mut c_void;
type EglBoolean = u32;
type EglInt = i32;
type EglEnum = u32;

type EglGetPlatformDisplayExt =
    unsafe extern "C" fn(EglEnum, *mut c_void, *const EglInt) -> EglDisplay;

const EGL_FALSE: EglBoolean = 0;
const EGL_NONE: EglInt = 0x3038;
const EGL_OPENGL_ES_API: EglEnum = 0x30A0;
const EGL_PLATFORM_ANGLE_ANGLE: EglEnum = 0x3202;
const EGL_PLATFORM_ANGLE_TYPE_ANGLE: EglInt = 0x3203;
const EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE: EglInt = 0x3489;
const EGL_SURFACE_TYPE: EglInt = 0x3033;
const EGL_PBUFFER_BIT: EglInt = 0x0001;
const EGL_RENDERABLE_TYPE: EglInt = 0x3040;
const EGL_OPENGL_ES2_BIT: EglInt = 0x0004;
const EGL_RED_SIZE: EglInt = 0x3024;
const EGL_GREEN_SIZE: EglInt = 0x3023;
const EGL_BLUE_SIZE: EglInt = 0x3022;
const EGL_ALPHA_SIZE: EglInt = 0x3021;
const EGL_WIDTH: EglInt = 0x3057;
const EGL_HEIGHT: EglInt = 0x3056;
const EGL_CONTEXT_CLIENT_VERSION: EglInt = 0x3098;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetProcAddress(name: *const i8) -> *const c_void;
    fn eglGetError() -> EglInt;
    fn eglInitialize(display: EglDisplay, major: *mut EglInt, minor: *mut EglInt) -> EglBoolean;
    fn eglBindAPI(api: EglEnum) -> EglBoolean;
    fn eglChooseConfig(
        display: EglDisplay,
        attributes: *const EglInt,
        configs: *mut EglConfig,
        config_size: EglInt,
        config_count: *mut EglInt,
    ) -> EglBoolean;
    fn eglCreatePbufferSurface(
        display: EglDisplay,
        config: EglConfig,
        attributes: *const EglInt,
    ) -> EglSurface;
    fn eglCreateContext(
        display: EglDisplay,
        config: EglConfig,
        share_context: EglContext,
        attributes: *const EglInt,
    ) -> EglContext;
    fn eglDestroyContext(display: EglDisplay, context: EglContext) -> EglBoolean;
    fn eglMakeCurrent(
        display: EglDisplay,
        draw: EglSurface,
        read: EglSurface,
        context: EglContext,
    ) -> EglBoolean;
}

#[derive(Clone, Copy)]
struct AngleGlobals {
    display: EglDisplay,
    config: EglConfig,
    surface: EglSurface,
    share_context: EglContext,
}

// ANGLE's EGL handles are process-global opaque handles. Access is serialized
// by EGL/virglrenderer, and these values remain live until renderer teardown.
unsafe impl Send for AngleGlobals {}
unsafe impl Sync for AngleGlobals {}

static ANGLE_GLOBALS: OnceLock<std::result::Result<AngleGlobals, EglInt>> = OnceLock::new();

fn angle_globals() -> Option<AngleGlobals> {
    ANGLE_GLOBALS
        .get()
        .and_then(|result| result.as_ref().ok().copied())
}

fn angle_initialize() -> std::result::Result<AngleGlobals, EglInt> {
    let proc_name = b"eglGetPlatformDisplayEXT\0";
    // SAFETY: ANGLE returns either a valid function address for the named EGL
    // extension entry point or null.
    let proc = unsafe { eglGetProcAddress(proc_name.as_ptr().cast()) };
    if proc.is_null() {
        eprintln!("ANGLE: eglGetPlatformDisplayEXT is unavailable");
        return Err(-1);
    }
    // SAFETY: The symbol is the EGL extension function named above.
    let get_platform_display: EglGetPlatformDisplayExt = unsafe { std::mem::transmute(proc) };
    let display_attributes = [
        EGL_PLATFORM_ANGLE_TYPE_ANGLE,
        EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE,
        EGL_NONE,
    ];
    // SAFETY: ANGLE accepts a null native display for its Metal backend and a
    // zero-terminated attribute list.
    let display = unsafe {
        get_platform_display(
            EGL_PLATFORM_ANGLE_ANGLE,
            ptr::null_mut(),
            display_attributes.as_ptr(),
        )
    };
    if display.is_null() {
        return Err(unsafe { eglGetError() });
    }

    let mut major = 0;
    let mut minor = 0;
    if unsafe { eglInitialize(display, &raw mut major, &raw mut minor) } == EGL_FALSE {
        return Err(unsafe { eglGetError() });
    }
    if unsafe { eglBindAPI(EGL_OPENGL_ES_API) } == EGL_FALSE {
        return Err(unsafe { eglGetError() });
    }

    let config_attributes = [
        EGL_SURFACE_TYPE,
        EGL_PBUFFER_BIT,
        EGL_RENDERABLE_TYPE,
        EGL_OPENGL_ES2_BIT,
        EGL_RED_SIZE,
        8,
        EGL_GREEN_SIZE,
        8,
        EGL_BLUE_SIZE,
        8,
        EGL_ALPHA_SIZE,
        8,
        EGL_NONE,
    ];
    let mut config = ptr::null_mut();
    let mut config_count = 0;
    if unsafe {
        eglChooseConfig(
            display,
            config_attributes.as_ptr(),
            &raw mut config,
            1,
            &raw mut config_count,
        )
    } == EGL_FALSE
        || config_count < 1
        || config.is_null()
    {
        return Err(unsafe { eglGetError() });
    }

    let surface_attributes = [EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE];
    let surface = unsafe { eglCreatePbufferSurface(display, config, surface_attributes.as_ptr()) };
    if surface.is_null() {
        return Err(unsafe { eglGetError() });
    }

    let context_attributes = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
    let share_context = unsafe {
        eglCreateContext(
            display,
            config,
            ptr::null_mut(),
            context_attributes.as_ptr(),
        )
    };
    if share_context.is_null() {
        return Err(unsafe { eglGetError() });
    }

    eprintln!("ANGLE: initialized EGL {major}.{minor} Metal backend for VirGL/DRI3");
    Ok(AngleGlobals {
        display,
        config,
        surface,
        share_context,
    })
}

fn require_angle_globals() -> Option<AngleGlobals> {
    match ANGLE_GLOBALS.get_or_init(angle_initialize) {
        Ok(globals) => Some(*globals),
        Err(status) => {
            eprintln!("ANGLE: initialization failed with EGL error {status:#x}");
            None
        }
    }
}

extern "C" fn create_gl_context(
    _cookie: *mut c_void,
    scanout: i32,
    parameters: *mut GlContextParameters,
) -> GlContext {
    let Some(globals) = require_angle_globals() else {
        return ptr::null_mut();
    };
    let (major, requested_shared) = if parameters.is_null() {
        (3, true)
    } else {
        // SAFETY: virglrenderer passes a live callback parameter struct for the
        // duration of this synchronous call.
        let parameters = unsafe { &*parameters };
        (
            if parameters.major_version > 0 {
                parameters.major_version.min(3)
            } else {
                3
            },
            parameters.shared,
        )
    };
    let attributes = [EGL_CONTEXT_CLIENT_VERSION, major, EGL_NONE];
    // Always share with the persistent context. The UTM Metal bridge requires
    // shared objects for transfer/synchronization across virgl contexts.
    let context = unsafe {
        eglCreateContext(
            globals.display,
            globals.config,
            globals.share_context,
            attributes.as_ptr(),
        )
    };
    if context.is_null() {
        eprintln!(
            "ANGLE: context creation failed: scanout={scanout}, requested_shared={requested_shared}, error={:#x}",
            unsafe { eglGetError() }
        );
    }
    context
}

extern "C" fn destroy_gl_context(_cookie: *mut c_void, context: GlContext) {
    if context.is_null() {
        return;
    }
    if let Some(globals) = angle_globals()
        && unsafe { eglDestroyContext(globals.display, context) } == EGL_FALSE
    {
        eprintln!("ANGLE: context destruction failed: error={:#x}", unsafe {
            eglGetError()
        });
    }
}

extern "C" fn make_gl_context_current(
    _cookie: *mut c_void,
    _scanout: i32,
    context: GlContext,
) -> i32 {
    let Some(globals) = angle_globals() else {
        return -1;
    };
    let (draw, read) = if context.is_null() {
        (ptr::null_mut(), ptr::null_mut())
    } else {
        (globals.surface, globals.surface)
    };
    if unsafe { eglMakeCurrent(globals.display, draw, read, context) } == EGL_FALSE {
        eprintln!("ANGLE: eglMakeCurrent failed: error={:#x}", unsafe {
            eglGetError()
        });
        -1
    } else {
        0
    }
}

extern "C" fn get_egl_display(_cookie: *mut c_void) -> *mut c_void {
    require_angle_globals().map_or(ptr::null_mut(), |globals| globals.display)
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

#[repr(C)]
struct RendererResourceCreateArgs {
    handle: u32,
    target: u32,
    format: u32,
    bind: u32,
    width: u32,
    height: u32,
    depth: u32,
    array_size: u32,
    last_level: u32,
    samples: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RendererResourceInfo {
    handle: u32,
    virgl_format: u32,
    width: u32,
    height: u32,
    depth: u32,
    flags: u32,
    texture_id: u32,
    stride: u32,
    drm_fourcc: i32,
    fd: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union RendererNativeHandle {
    d3d_texture: *mut c_void,
    native_handle: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RendererResourceInfoExt {
    version: i32,
    base: RendererResourceInfo,
    has_dmabuf_export: bool,
    planes: i32,
    modifiers: u64,
    handle: RendererNativeHandle,
    native_type: i32,
}

const RESOURCE_INFO_EXT_VERSION: i32 = 1;

#[derive(Debug, Clone, Copy)]
pub(crate) struct RendererNativeTexture {
    pub(crate) handle: *mut c_void,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[repr(C)]
struct RendererBox {
    x: u32,
    y: u32,
    z: u32,
    width: u32,
    height: u32,
    depth: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RendererResource3d {
    pub(crate) target: u32,
    pub(crate) format: u32,
    pub(crate) bind: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: u32,
    pub(crate) array_size: u32,
    pub(crate) last_level: u32,
    pub(crate) samples: u32,
    pub(crate) flags: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RendererTransfer3d {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) z: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: u32,
    pub(crate) level: u32,
    pub(crate) stride: u32,
    pub(crate) layer_stride: u32,
    pub(crate) offset: u64,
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
    fn virgl_renderer_resource_create(
        args: *mut RendererResourceCreateArgs,
        iovecs: *mut RendererIovec,
        iovec_count: u32,
    ) -> i32;
    fn virgl_renderer_resource_get_info_ext(
        resource_id: i32,
        info: *mut RendererResourceInfoExt,
    ) -> i32;

    fn virgl_renderer_resource_create_blob(args: *const RendererBlobArgs) -> i32;
    fn virgl_renderer_resource_unref(resource_id: u32);
    fn virgl_renderer_resource_attach_iov(
        resource_id: i32,
        iovecs: *mut RendererIovec,
        iovec_count: i32,
    ) -> i32;
    fn virgl_renderer_resource_detach_iov(
        resource_id: i32,
        iovecs: *mut *mut RendererIovec,
        iovec_count: *mut i32,
    );
    fn virgl_renderer_transfer_write_iov(
        resource_id: u32,
        context_id: u32,
        level: i32,
        stride: u32,
        layer_stride: u32,
        region: *mut RendererBox,
        offset: u64,
        iovecs: *mut RendererIovec,
        iovec_count: u32,
    ) -> i32;
    fn virgl_renderer_transfer_read_iov(
        resource_id: u32,
        context_id: u32,
        level: u32,
        stride: u32,
        layer_stride: u32,
        region: *mut RendererBox,
        offset: u64,
        iovecs: *mut RendererIovec,
        iovec_count: i32,
    ) -> i32;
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
    backing_iovecs: Mutex<BTreeMap<u32, Box<[RendererIovec]>>>,
}

#[allow(clippy::unused_self)]
impl VirglRenderer {
    pub(crate) fn initialize() -> Result<Self> {
        let callbacks = Box::new(RendererCallbacks {
            version: CALLBACKS_VERSION,
            write_fence: Some(write_fence),
            create_gl_context: Some(create_gl_context),
            destroy_gl_context: Some(destroy_gl_context),
            make_current: Some(make_gl_context_current),
            get_drm_fd: None,
            write_context_fence: Some(write_context_fence),
            get_server_fd: None,
            get_egl_display: Some(get_egl_display),
        });
        let mut callback_state = Box::<CallbackState>::default();
        let cookie = (&raw mut *callback_state).cast::<c_void>();
        let flags = VIRGL_RENDERER_THREAD_SYNC
            | VIRGL_RENDERER_USE_SURFACELESS
            | VIRGL_RENDERER_USE_GLES
            | VIRGL_RENDERER_USE_EXTERNAL_BLOB
            | VIRGL_RENDERER_VENUS
            | VIRGL_RENDERER_ASYNC_FENCE_CB
            | VIRGL_RENDERER_RENDER_SERVER
            | VIRGL_RENDERER_NATIVE_SHARE_TEXTURE
            | VIRGL_RENDERER_NEPTUNE;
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
            backing_iovecs: Mutex::new(BTreeMap::new()),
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

    pub(crate) fn create_resource_3d(
        &self,
        resource_id: u32,
        info: RendererResource3d,
    ) -> Result<()> {
        let mut args = RendererResourceCreateArgs {
            handle: resource_id,
            target: info.target,
            format: info.format,
            bind: info.bind,
            width: info.width,
            height: info.height,
            depth: info.depth,
            array_size: info.array_size,
            last_level: info.last_level,
            samples: info.samples,
            flags: info.flags,
        };
        let status = unsafe { virgl_renderer_resource_create(&raw mut args, ptr::null_mut(), 0) };
        renderer_status("create classic 3D resource", status)
    }

    pub(crate) fn attach_backing(
        &self,
        resource_id: u32,
        guest_iovecs: &[GuestIovec],
    ) -> Result<()> {
        let mut iovecs: Box<[RendererIovec]> = guest_iovecs
            .iter()
            .map(|entry| RendererIovec {
                base: entry.host_address as *mut c_void,
                length: entry.length,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let count: i32 = iovecs
            .len()
            .try_into()
            .context("too many classic 3D backing iovecs")?;
        let renderer_resource_id: i32 = resource_id
            .try_into()
            .context("classic 3D resource ID exceeds i32")?;
        let status = unsafe {
            virgl_renderer_resource_attach_iov(renderer_resource_id, iovecs.as_mut_ptr(), count)
        };
        renderer_status("attach classic 3D backing", status)?;
        self.backing_iovecs
            .lock()
            .map_err(|_| anyhow::anyhow!("renderer backing-iovec state is poisoned"))?
            .insert(resource_id, iovecs);
        Ok(())
    }

    pub(crate) fn detach_backing(&self, resource_id: u32) -> Result<()> {
        let mut iovecs = ptr::null_mut();
        let mut count = 0;
        let renderer_resource_id: i32 = resource_id
            .try_into()
            .context("classic 3D resource ID exceeds i32")?;
        unsafe {
            virgl_renderer_resource_detach_iov(
                renderer_resource_id,
                &raw mut iovecs,
                &raw mut count,
            );
        }
        self.backing_iovecs
            .lock()
            .map_err(|_| anyhow::anyhow!("renderer backing-iovec state is poisoned"))?
            .remove(&resource_id);
        Ok(())
    }

    fn transfer_3d(
        &self,
        context_id: u32,
        resource_id: u32,
        transfer: RendererTransfer3d,
        read: bool,
    ) -> Result<()> {
        let mut region = RendererBox {
            x: transfer.x,
            y: transfer.y,
            z: transfer.z,
            width: transfer.width,
            height: transfer.height,
            depth: transfer.depth,
        };
        let transfer_level: i32 = transfer
            .level
            .try_into()
            .context("classic 3D transfer level exceeds i32")?;
        let status = unsafe {
            if read {
                virgl_renderer_transfer_read_iov(
                    resource_id,
                    context_id,
                    transfer.level,
                    transfer.stride,
                    transfer.layer_stride,
                    &raw mut region,
                    transfer.offset,
                    ptr::null_mut(),
                    0,
                )
            } else {
                virgl_renderer_transfer_write_iov(
                    resource_id,
                    context_id,
                    transfer_level,
                    transfer.stride,
                    transfer.layer_stride,
                    &raw mut region,
                    transfer.offset,
                    ptr::null_mut(),
                    0,
                )
            }
        };
        renderer_status(
            if read {
                "transfer classic 3D resource from host"
            } else {
                "transfer classic 3D resource to host"
            },
            status,
        )
    }

    pub(crate) fn transfer_to_host_3d(
        &self,
        context_id: u32,
        resource_id: u32,
        transfer: RendererTransfer3d,
    ) -> Result<()> {
        self.transfer_3d(context_id, resource_id, transfer, false)
    }

    pub(crate) fn transfer_from_host_3d(
        &self,
        context_id: u32,
        resource_id: u32,
        transfer: RendererTransfer3d,
    ) -> Result<()> {
        self.transfer_3d(context_id, resource_id, transfer, true)
    }

    pub(crate) fn native_texture(&self, resource_id: u32) -> Result<RendererNativeTexture> {
        let renderer_resource_id: i32 = resource_id
            .try_into()
            .context("classic 3D resource ID exceeds i32")?;
        // SAFETY: The C ABI structure is plain data and zero is a valid
        // initialization for every field before setting the required version.
        let mut info: RendererResourceInfoExt = unsafe { std::mem::zeroed() };
        info.version = RESOURCE_INFO_EXT_VERSION;
        // SAFETY: info is valid writable storage and the resource remains
        // owned by virglrenderer for the duration of this synchronous query.
        let status =
            unsafe { virgl_renderer_resource_get_info_ext(renderer_resource_id, &raw mut info) };
        renderer_status("query classic 3D native texture", status)?;
        if info.native_type != NATIVE_HANDLE_METAL_TEXTURE {
            bail!(
                "classic 3D resource {resource_id} has native handle type {}, expected Metal texture",
                info.native_type
            );
        }
        // SAFETY: native_type above identifies this union member.
        let handle = unsafe { info.handle.native_handle };
        if handle.is_null() || info.base.width == 0 || info.base.height == 0 {
            bail!("classic 3D resource {resource_id} returned an invalid Metal texture");
        }
        Ok(RendererNativeTexture {
            handle,
            width: info.base.width,
            height: info.base.height,
        })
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
        if let Ok(mut backing) = self.backing_iovecs.lock() {
            backing.remove(&resource_id);
        }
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
        if let Ok(mut backing) = self.backing_iovecs.lock() {
            backing.clear();
        }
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
    println!("native VirGL + Venus + Neptune renderer initialized");
    for (id, name) in [
        (CAPSET_VIRGL, "VirGL"),
        (CAPSET_VIRGL2, "VirGL2"),
        (CAPSET_VENUS, "Venus"),
        (CAPSET_NEPTUNE, "Neptune"),
    ] {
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
