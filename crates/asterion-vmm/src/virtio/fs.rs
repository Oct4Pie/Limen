//! virtio-fs device: shares one Mac folder with the guest as a FUSE
//! passthrough filesystem.
//!
//! The guest kernel's `virtiofs` driver sends FUSE requests over the request
//! queue; this device answers them against the host folder. Requests are
//! served synchronously on the device-model thread, like virtio-blk.
//!
//! Containment: every node is a path relative to the canonical share root.
//! Before touching a path, the server opens its parent directory with macOS
//! `O_NOFOLLOW_ANY`, so no component may be a symlink and a guest cannot
//! reach outside the share through a link it created (or through a stale
//! node whose parent was replaced by one). Final components are never
//! followed either. Symlinks inside the share still work: the guest kernel
//! resolves them itself, in its own namespace.
//!
//! Ownership: Mac owners have no meaning in the guest, so every file is
//! presented as owned by the desktop account (uid/gid 1000); ownership
//! changes are accepted and ignored. Mode bits pass through, and a read-only
//! share clears the write bits it reports.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder, File, OpenOptions},
    io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};

use super::{Descriptor, DescriptorChain, GuestAddressSpace, MmioAction, MmioTransport};

const DEVICE_ID: u32 = 26;
const HIPRIO_QUEUE_SIZE: u16 = 128;
// The guest bounds each request's page count by the request-queue size, so a
// larger queue allows larger reads and writes per request.
const REQUEST_QUEUE_SIZE: u16 = 1024;
const TAG_BYTES: usize = 36;
const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_WRITE: u32 = 1024 * 1024;
const MAX_PAGES: u16 = 256;

const GUEST_OWNER: u32 = 1000;
const ROOT_NODE: u64 = 1;
const TTL: Duration = Duration::from_secs(1);

const IN_HEADER: usize = 40;
const OUT_HEADER: usize = 16;

// FUSE opcodes (include/uapi/linux/fuse.h).
const LOOKUP: u32 = 1;
const FORGET: u32 = 2;
const GETATTR: u32 = 3;
const SETATTR: u32 = 4;
const READLINK: u32 = 5;
const SYMLINK: u32 = 6;
const MKNOD: u32 = 8;
const MKDIR: u32 = 9;
const UNLINK: u32 = 10;
const RMDIR: u32 = 11;
const RENAME: u32 = 12;
const LINK: u32 = 13;
const OPEN: u32 = 14;
const READ: u32 = 15;
const WRITE: u32 = 16;
const STATFS: u32 = 17;
const RELEASE: u32 = 18;
const FSYNC: u32 = 20;
const FLUSH: u32 = 25;
const INIT: u32 = 26;
const OPENDIR: u32 = 27;
const READDIR: u32 = 28;
const RELEASEDIR: u32 = 29;
const FSYNCDIR: u32 = 30;
const ACCESS: u32 = 34;
const CREATE: u32 = 35;
const INTERRUPT: u32 = 36;
const DESTROY: u32 = 38;
const BATCH_FORGET: u32 = 42;
const RENAME2: u32 = 45;
const SYNCFS: u32 = 50;

const FUSE_KERNEL_VERSION: u32 = 7;
const FUSE_KERNEL_MINOR_VERSION: u32 = 31;
const FUSE_ASYNC_READ: u32 = 1 << 0;
const FUSE_BIG_WRITES: u32 = 1 << 5;
const FUSE_AUTO_INVAL_DATA: u32 = 1 << 12;
const FUSE_MAX_PAGES: u32 = 1 << 22;
const FOPEN_KEEP_CACHE: u32 = 1 << 1;
const FUSE_GETATTR_FH: u32 = 1 << 0;

const FATTR_MODE: u32 = 1 << 0;
const FATTR_SIZE: u32 = 1 << 3;
const FATTR_ATIME: u32 = 1 << 4;
const FATTR_MTIME: u32 = 1 << 5;
const FATTR_FH: u32 = 1 << 6;
const FATTR_ATIME_NOW: u32 = 1 << 7;
const FATTR_MTIME_NOW: u32 = 1 << 8;

// Linux open(2) flags as the guest encodes them (arm64 uses the generic set).
const LINUX_O_ACCMODE: u32 = 0o3;
const LINUX_O_WRONLY: u32 = 0o1;
const LINUX_O_RDWR: u32 = 0o2;
const LINUX_O_EXCL: u32 = 0o200;
const LINUX_O_TRUNC: u32 = 0o1000;
const RENAME_NOREPLACE: u32 = 1 << 0;
const LINUX_W_OK: u32 = 2;

const S_IFMT: u32 = 0o170_000;
const S_IFREG: u32 = 0o100_000;

// Linux errno values sent back to the guest.
const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const EIO: i32 = 5;
const EBADF: i32 = 9;
const EEXIST: i32 = 17;
const EINVAL: i32 = 22;
const EROFS: i32 = 30;
const ENOSYS: i32 = 38;
const EPROTO: i32 = 71;

type Reply = std::result::Result<Vec<u8>, i32>;

pub(crate) struct FsDevice {
    transport: MmioTransport,
    config: [u8; TAG_BYTES + 4],
    server: FuseServer,
}

impl FsDevice {
    /// Share `root` under `tag`. The folder must exist; it is canonicalized
    /// once so containment checks never depend on symlinks above the share.
    pub(crate) fn new(tag: &str, root: &Path, read_only: bool) -> Result<Self> {
        if tag.is_empty() || tag.len() > TAG_BYTES {
            bail!("virtio-fs tag {tag:?} must be 1-{TAG_BYTES} bytes");
        }
        let root = fs::canonicalize(root)
            .with_context(|| format!("shared folder {} is not available", root.display()))?;
        if !root.is_dir() {
            bail!("shared folder {} is not a directory", root.display());
        }
        let mut config = [0_u8; TAG_BYTES + 4];
        config[..tag.len()].copy_from_slice(tag.as_bytes());
        config[TAG_BYTES..].copy_from_slice(&1_u32.to_le_bytes());
        Ok(Self {
            transport: MmioTransport::new(DEVICE_ID, 0, &[HIPRIO_QUEUE_SIZE, REQUEST_QUEUE_SIZE]),
            config,
            server: FuseServer::new(root, read_only),
        })
    }

    pub(crate) fn read(&self, offset: u64, size: usize) -> Result<u64> {
        if offset < 0x100 {
            return Ok(u64::from(self.transport.read(offset, size)?));
        }
        let start = usize::try_from(offset - 0x100).context("config offset does not fit")?;
        if !matches!(size, 1 | 2 | 4) || start + size > self.config.len() {
            bail!("invalid virtio-fs config read: offset={offset:#x}, size={size}");
        }
        let mut value = [0_u8; 8];
        value[..size].copy_from_slice(&self.config[start..start + size]);
        Ok(u64::from_le_bytes(value))
    }

    pub(crate) fn write(
        &mut self,
        offset: u64,
        size: usize,
        value: u64,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if offset >= 0x100 {
            bail!("virtio-fs configuration is read-only");
        }
        let value: u32 = value
            .try_into()
            .map_err(|_| anyhow::anyhow!("virtio-mmio control write does not fit u32"))?;
        match self.transport.write(offset, size, value)? {
            MmioAction::None => {}
            MmioAction::Reset => self.server.reset(),
            MmioAction::Notify(queue_index) => self.process_queue(queue_index, memory)?,
        }
        Ok(())
    }

    pub(crate) fn interrupt_asserted(&self) -> bool {
        self.transport.interrupt_asserted()
    }

    fn process_queue(
        &mut self,
        queue_index: u16,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        loop {
            let Some(chain) = self
                .transport
                .queue_mut(queue_index)?
                .pop_available(memory)?
            else {
                break;
            };
            let written = self.process_chain(memory, &chain)?;
            if self
                .transport
                .queue_mut(queue_index)?
                .add_used(memory, chain.head, written)?
            {
                self.transport.raise_used_interrupt();
            }
        }
        Ok(())
    }

    fn process_chain(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        chain: &DescriptorChain,
    ) -> Result<u32> {
        let split = chain
            .descriptors
            .iter()
            .position(|descriptor| descriptor.writable)
            .unwrap_or(chain.descriptors.len());
        let (readable, writable) = chain.descriptors.split_at(split);
        let request = read_descriptors(memory, readable)?;
        let Some(mut reply) = self.server.handle(&request) else {
            return Ok(0);
        };
        let capacity = descriptor_bytes(writable)?;
        if reply.len() > capacity {
            // A guest that offers too small a buffer gets an I/O error for
            // that request rather than stopping the VM.
            eprintln!(
                "virtio-fs: {}-byte reply does not fit the {capacity}-byte guest buffer",
                reply.len()
            );
            let unique = u64::from_le_bytes(reply[8..16].try_into().expect("reply header"));
            reply = self::reply(unique, -EIO, &[]);
            if reply.len() > capacity {
                return Ok(0);
            }
        }
        write_descriptors(memory, writable, &reply)?;
        u32::try_from(reply.len()).context("virtio-fs reply length exceeds u32")
    }
}

fn descriptor_bytes(descriptors: &[Descriptor]) -> Result<usize> {
    descriptors.iter().try_fold(0_usize, |total, descriptor| {
        let total = total
            .checked_add(usize::try_from(descriptor.length)?)
            .context("descriptor length overflow")?;
        if total > MAX_REQUEST_BYTES {
            bail!("virtio-fs request exceeds {MAX_REQUEST_BYTES} bytes");
        }
        Ok(total)
    })
}

fn read_descriptors(
    memory: &impl GuestAddressSpace,
    descriptors: &[Descriptor],
) -> Result<Vec<u8>> {
    let mut bytes = vec![0_u8; descriptor_bytes(descriptors)?];
    let mut start = 0;
    for descriptor in descriptors {
        let end = start + usize::try_from(descriptor.length)?;
        memory.read(descriptor.address, &mut bytes[start..end])?;
        start = end;
    }
    Ok(bytes)
}

fn write_descriptors(
    memory: &mut impl GuestAddressSpace,
    descriptors: &[Descriptor],
    bytes: &[u8],
) -> Result<()> {
    let mut consumed = 0;
    for descriptor in descriptors {
        if consumed == bytes.len() {
            break;
        }
        let count = usize::try_from(descriptor.length)?.min(bytes.len() - consumed);
        memory.write(descriptor.address, &bytes[consumed..consumed + count])?;
        consumed += count;
    }
    Ok(())
}

struct Node {
    /// Path relative to the share root; empty for the root itself.
    path: PathBuf,
    lookups: u64,
    /// Set when the name was removed; the node then only serves open handles.
    unlinked: bool,
}

struct DirectoryEntry {
    name: OsString,
    ino: u64,
    kind: u32,
}

enum Handle {
    File(File),
    Directory(Vec<DirectoryEntry>),
}

struct FuseServer {
    root: PathBuf,
    read_only: bool,
    nodes: HashMap<u64, Node>,
    by_path: HashMap<PathBuf, u64>,
    next_node: u64,
    handles: HashMap<u64, Handle>,
    next_handle: u64,
}

/// A little-endian cursor over a request body.
struct Body<'a>(&'a [u8]);

impl<'a> Body<'a> {
    fn take(&mut self, count: usize) -> std::result::Result<&'a [u8], i32> {
        if self.0.len() < count {
            return Err(EINVAL);
        }
        let (head, tail) = self.0.split_at(count);
        self.0 = tail;
        Ok(head)
    }

    fn u32(&mut self) -> std::result::Result<u32, i32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> std::result::Result<u64, i32> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn skip(&mut self, count: usize) -> std::result::Result<(), i32> {
        self.take(count).map(|_| ())
    }

    /// A NUL-terminated single path component.
    fn name(&mut self) -> std::result::Result<&'a OsStr, i32> {
        let end = self.0.iter().position(|&byte| byte == 0).ok_or(EINVAL)?;
        let name = &self.0[..end];
        self.0 = &self.0[end + 1..];
        if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
            return Err(EINVAL);
        }
        Ok(OsStr::from_bytes(name))
    }

    /// A NUL-terminated byte string with no component rules (symlink target).
    fn bytes_until_nul(&mut self) -> std::result::Result<&'a [u8], i32> {
        let end = self.0.iter().position(|&byte| byte == 0).ok_or(EINVAL)?;
        let value = &self.0[..end];
        self.0 = &self.0[end + 1..];
        Ok(value)
    }
}

impl FuseServer {
    fn new(root: PathBuf, read_only: bool) -> Self {
        let mut server = Self {
            root,
            read_only,
            nodes: HashMap::new(),
            by_path: HashMap::new(),
            next_node: ROOT_NODE + 1,
            handles: HashMap::new(),
            next_handle: 1,
        };
        server.reset();
        server
    }

    fn reset(&mut self) {
        self.nodes.clear();
        self.by_path.clear();
        self.handles.clear();
        self.nodes.insert(
            ROOT_NODE,
            Node {
                path: PathBuf::new(),
                lookups: 1,
                unlinked: false,
            },
        );
        self.by_path.insert(PathBuf::new(), ROOT_NODE);
    }

    /// Serve one request; `None` means the opcode takes no reply.
    fn handle(&mut self, request: &[u8]) -> Option<Vec<u8>> {
        if request.len() < IN_HEADER {
            eprintln!(
                "virtio-fs: dropped a {}-byte request without a header",
                request.len()
            );
            return None;
        }
        let length = u32::from_le_bytes(request[0..4].try_into().unwrap()) as usize;
        let opcode = u32::from_le_bytes(request[4..8].try_into().unwrap());
        let unique = u64::from_le_bytes(request[8..16].try_into().unwrap());
        let node = u64::from_le_bytes(request[16..24].try_into().unwrap());
        let extension_bytes =
            usize::from(u16::from_le_bytes(request[36..38].try_into().unwrap())) * 8;
        let end = length.min(request.len());
        let body_end = end.saturating_sub(extension_bytes).max(IN_HEADER);
        let mut body = Body(&request[IN_HEADER..body_end]);
        let result = match opcode {
            FORGET => {
                if let Ok(count) = body.u64() {
                    self.forget(node, count);
                }
                return None;
            }
            BATCH_FORGET => {
                self.batch_forget(&mut body);
                return None;
            }
            INTERRUPT => return None,
            INIT => Self::init(&mut body),
            DESTROY => {
                self.reset();
                Ok(Vec::new())
            }
            LOOKUP => body.name().and_then(|name| self.lookup(node, name)),
            GETATTR => self.getattr(node, &mut body),
            SETATTR => self.setattr(node, &mut body),
            READLINK => self.readlink(node),
            SYMLINK => self.symlink(node, &mut body),
            MKNOD => self.mknod(node, &mut body),
            MKDIR => self.mkdir(node, &mut body),
            UNLINK => body.name().and_then(|name| self.remove(node, name, false)),
            RMDIR => body.name().and_then(|name| self.remove(node, name, true)),
            RENAME => self.rename(node, &mut body, false),
            RENAME2 => self.rename(node, &mut body, true),
            LINK => self.link(node, &mut body),
            OPEN => self.open(node, &mut body),
            CREATE => self.create(node, &mut body),
            READ => self.read(&mut body),
            WRITE => self.write(&mut body),
            RELEASE | RELEASEDIR => body.u64().map(|handle| {
                self.handles.remove(&handle);
                Vec::new()
            }),
            FLUSH | FSYNCDIR | SYNCFS => Ok(Vec::new()),
            FSYNC => self.fsync(&mut body),
            STATFS => self.statfs(),
            OPENDIR => self.opendir(node),
            READDIR => self.readdir(&mut body),
            ACCESS => self.access(node, &mut body),
            // Extended attributes, locks, fallocate, lseek, copy_file_range,
            // DAX mappings and statx: the guest kernel caches ENOSYS and
            // falls back to its generic behaviour.
            _ => Err(ENOSYS),
        };
        Some(match result {
            Ok(payload) => reply(unique, 0, &payload),
            Err(errno) => reply(unique, -errno, &[]),
        })
    }

    fn init(body: &mut Body<'_>) -> Reply {
        let major = body.u32()?;
        let minor = body.u32()?;
        let max_readahead = body.u32()?;
        let flags = body.u32()?;
        if major != FUSE_KERNEL_VERSION {
            eprintln!("virtio-fs: guest speaks FUSE {major}.{minor}; only 7.x is supported");
            return Err(EPROTO);
        }
        let supported = FUSE_ASYNC_READ | FUSE_BIG_WRITES | FUSE_AUTO_INVAL_DATA | FUSE_MAX_PAGES;
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&FUSE_KERNEL_VERSION.to_le_bytes());
        out.extend_from_slice(&minor.min(FUSE_KERNEL_MINOR_VERSION).to_le_bytes());
        out.extend_from_slice(&max_readahead.to_le_bytes());
        out.extend_from_slice(&(flags & supported).to_le_bytes());
        out.extend_from_slice(&64_u16.to_le_bytes()); // max_background
        out.extend_from_slice(&48_u16.to_le_bytes()); // congestion_threshold
        out.extend_from_slice(&MAX_WRITE.to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes()); // time_gran: nanoseconds
        out.extend_from_slice(&MAX_PAGES.to_le_bytes());
        out.resize(64, 0);
        Ok(out)
    }

    fn forget(&mut self, node: u64, count: u64) {
        if node == ROOT_NODE {
            return;
        }
        let Some(entry) = self.nodes.get_mut(&node) else {
            return;
        };
        entry.lookups = entry.lookups.saturating_sub(count);
        if entry.lookups == 0 {
            let entry = self.nodes.remove(&node).expect("node exists");
            if self.by_path.get(&entry.path) == Some(&node) {
                self.by_path.remove(&entry.path);
            }
        }
    }

    fn batch_forget(&mut self, body: &mut Body<'_>) {
        let Ok(count) = body.u32() else { return };
        if body.skip(4).is_err() {
            return;
        }
        for _ in 0..count {
            let (Ok(node), Ok(lookups)) = (body.u64(), body.u64()) else {
                return;
            };
            self.forget(node, lookups);
        }
    }

    fn node_path(&self, node: u64) -> std::result::Result<&Path, i32> {
        let entry = self.nodes.get(&node).ok_or(ENOENT)?;
        if entry.unlinked {
            return Err(ENOENT);
        }
        Ok(&entry.path)
    }

    /// Absolute host path for a share-relative path, after proving that no
    /// component of its parent is a symlink.
    fn host_path(&self, relative: &Path) -> std::result::Result<PathBuf, i32> {
        if let Some(parent) = relative.parent()
            && !parent.as_os_str().is_empty()
        {
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
                .open(self.root.join(parent))
                .map_err(|error| errno(&error))?;
        }
        Ok(self.root.join(relative))
    }

    fn child(&self, parent: u64, name: &OsStr) -> std::result::Result<(PathBuf, PathBuf), i32> {
        let relative = self.node_path(parent)?.join(name);
        let host = self.host_path(&relative)?;
        Ok((relative, host))
    }

    fn open_options() -> OpenOptions {
        let mut options = OpenOptions::new();
        options.custom_flags(libc::O_NOFOLLOW_ANY);
        options
    }

    fn require_writable(&self) -> std::result::Result<(), i32> {
        if self.read_only { Err(EROFS) } else { Ok(()) }
    }

    /// Return the node for `relative`, adding one lookup reference.
    fn remember(&mut self, relative: PathBuf) -> u64 {
        if let Some(&node) = self.by_path.get(&relative) {
            self.nodes
                .get_mut(&node)
                .expect("indexed node exists")
                .lookups += 1;
            return node;
        }
        let node = self.next_node;
        self.next_node += 1;
        self.by_path.insert(relative.clone(), node);
        self.nodes.insert(
            node,
            Node {
                path: relative,
                lookups: 1,
                unlinked: false,
            },
        );
        node
    }

    fn entry(&mut self, relative: PathBuf, host: &Path) -> Reply {
        let metadata = fs::symlink_metadata(host).map_err(|error| errno(&error))?;
        let node = self.remember(relative);
        let mut out = Vec::with_capacity(128);
        out.extend_from_slice(&node.to_le_bytes());
        out.extend_from_slice(&0_u64.to_le_bytes()); // generation
        out.extend_from_slice(&TTL.as_secs().to_le_bytes());
        out.extend_from_slice(&TTL.as_secs().to_le_bytes());
        out.extend_from_slice(&TTL.subsec_nanos().to_le_bytes());
        out.extend_from_slice(&TTL.subsec_nanos().to_le_bytes());
        self.push_attr(&mut out, &metadata);
        Ok(out)
    }

    fn attr_reply(&self, metadata: &fs::Metadata) -> Vec<u8> {
        let mut out = Vec::with_capacity(104);
        out.extend_from_slice(&TTL.as_secs().to_le_bytes());
        out.extend_from_slice(&TTL.subsec_nanos().to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        self.push_attr(&mut out, metadata);
        out
    }

    fn push_attr(&self, out: &mut Vec<u8>, metadata: &fs::Metadata) {
        let mut mode = metadata.mode();
        if self.read_only {
            mode &= !0o222;
        }
        let seconds = |value: i64| u64::try_from(value).unwrap_or(0);
        let nanos = |value: i64| u32::try_from(value).unwrap_or(0);
        out.extend_from_slice(&metadata.ino().to_le_bytes());
        out.extend_from_slice(&metadata.size().to_le_bytes());
        out.extend_from_slice(&metadata.blocks().to_le_bytes());
        out.extend_from_slice(&seconds(metadata.atime()).to_le_bytes());
        out.extend_from_slice(&seconds(metadata.mtime()).to_le_bytes());
        out.extend_from_slice(&seconds(metadata.ctime()).to_le_bytes());
        out.extend_from_slice(&nanos(metadata.atime_nsec()).to_le_bytes());
        out.extend_from_slice(&nanos(metadata.mtime_nsec()).to_le_bytes());
        out.extend_from_slice(&nanos(metadata.ctime_nsec()).to_le_bytes());
        out.extend_from_slice(&mode.to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(metadata.nlink())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        out.extend_from_slice(&GUEST_OWNER.to_le_bytes());
        out.extend_from_slice(&GUEST_OWNER.to_le_bytes());
        out.extend_from_slice(&u32::try_from(metadata.rdev()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(metadata.blksize())
                .unwrap_or(4096)
                .to_le_bytes(),
        );
        out.extend_from_slice(&0_u32.to_le_bytes()); // flags
    }

    fn lookup(&mut self, parent: u64, name: &OsStr) -> Reply {
        let (relative, host) = self.child(parent, name)?;
        self.entry(relative, &host)
    }

    fn metadata(&self, node: u64) -> std::result::Result<fs::Metadata, i32> {
        let host = self.host_path(self.node_path(node)?)?;
        fs::symlink_metadata(host).map_err(|error| errno(&error))
    }

    fn file_handle(&self, handle: u64) -> std::result::Result<&File, i32> {
        match self.handles.get(&handle) {
            Some(Handle::File(file)) => Ok(file),
            _ => Err(EBADF),
        }
    }

    fn getattr(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        let flags = body.u32().unwrap_or(0);
        body.skip(4).ok();
        let handle = body.u64().unwrap_or(0);
        let metadata = if flags & FUSE_GETATTR_FH != 0 && self.file_handle(handle).is_ok() {
            self.file_handle(handle)?
                .metadata()
                .map_err(|error| errno(&error))?
        } else {
            self.metadata(node)?
        };
        Ok(self.attr_reply(&metadata))
    }

    fn setattr(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        let valid = body.u32()?;
        body.skip(4)?;
        let handle = body.u64()?;
        let size = body.u64()?;
        body.skip(8)?; // lock_owner
        let atime = body.u64()?;
        let mtime = body.u64()?;
        body.skip(8)?; // ctime
        let atime_nanos = body.u32()?;
        let mtime_nanos = body.u32()?;
        body.skip(4)?; // ctimensec
        let mode = body.u32()?;
        // Ownership changes (FATTR_UID/GID) are accepted and ignored.
        let touches =
            FATTR_MODE | FATTR_SIZE | FATTR_ATIME | FATTR_MTIME | FATTR_ATIME_NOW | FATTR_MTIME_NOW;
        if valid & touches != 0 {
            self.require_writable()?;
        }
        let host = self.host_path(self.node_path(node)?)?;
        let is_link =
            fs::symlink_metadata(&host).is_ok_and(|metadata| metadata.file_type().is_symlink());
        if valid & FATTR_MODE != 0 && !is_link {
            fs::set_permissions(&host, fs::Permissions::from_mode(mode & 0o7777))
                .map_err(|error| errno(&error))?;
        }
        if valid & FATTR_SIZE != 0 {
            let result = if valid & FATTR_FH != 0 && self.file_handle(handle).is_ok() {
                self.file_handle(handle)?.set_len(size)
            } else {
                Self::open_options()
                    .write(true)
                    .open(&host)
                    .and_then(|file| file.set_len(size))
            };
            result.map_err(|error| errno(&error))?;
        }
        let time = |seconds: u64, nanos: u32, now: bool| {
            if now {
                SystemTime::now()
            } else {
                UNIX_EPOCH + Duration::new(seconds, nanos)
            }
        };
        if valid & (FATTR_ATIME | FATTR_MTIME) != 0 && !is_link {
            let mut times = fs::FileTimes::new();
            if valid & FATTR_ATIME != 0 {
                times = times.set_accessed(time(atime, atime_nanos, valid & FATTR_ATIME_NOW != 0));
            }
            if valid & FATTR_MTIME != 0 {
                times = times.set_modified(time(mtime, mtime_nanos, valid & FATTR_MTIME_NOW != 0));
            }
            Self::open_options()
                .read(true)
                .open(&host)
                .and_then(|file| file.set_times(times))
                .map_err(|error| errno(&error))?;
        }
        let metadata = fs::symlink_metadata(&host).map_err(|error| errno(&error))?;
        Ok(self.attr_reply(&metadata))
    }

    fn readlink(&mut self, node: u64) -> Reply {
        let host = self.host_path(self.node_path(node)?)?;
        let target = fs::read_link(host).map_err(|error| errno(&error))?;
        Ok(target.into_os_string().into_vec())
    }

    fn symlink(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        self.require_writable()?;
        let name = body.name()?;
        let target = OsStr::from_bytes(body.bytes_until_nul()?);
        let (relative, host) = self.child(parent, name)?;
        std::os::unix::fs::symlink(target, &host).map_err(|error| errno(&error))?;
        self.entry(relative, &host)
    }

    fn mknod(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        self.require_writable()?;
        let mode = body.u32()?;
        body.skip(4)?; // rdev
        let umask = body.u32()?;
        body.skip(4)?;
        let name = body.name()?;
        if mode & S_IFMT != S_IFREG {
            return Err(EPERM);
        }
        let (relative, host) = self.child(parent, name)?;
        Self::open_options()
            .write(true)
            .create_new(true)
            .mode(mode & !umask & 0o7777)
            .open(&host)
            .map_err(|error| errno(&error))?;
        self.entry(relative, &host)
    }

    fn mkdir(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        self.require_writable()?;
        let mode = body.u32()?;
        let umask = body.u32()?;
        let name = body.name()?;
        let (relative, host) = self.child(parent, name)?;
        DirBuilder::new()
            .mode(mode & !umask & 0o7777)
            .create(&host)
            .map_err(|error| errno(&error))?;
        self.entry(relative, &host)
    }

    fn detach(&mut self, relative: &Path) {
        if let Some(node) = self.by_path.remove(relative)
            && let Some(entry) = self.nodes.get_mut(&node)
        {
            entry.unlinked = true;
        }
    }

    fn remove(&mut self, parent: u64, name: &OsStr, directory: bool) -> Reply {
        self.require_writable()?;
        let (relative, host) = self.child(parent, name)?;
        if directory {
            fs::remove_dir(&host)
        } else {
            fs::remove_file(&host)
        }
        .map_err(|error| errno(&error))?;
        self.detach(&relative);
        Ok(Vec::new())
    }

    fn rename(&mut self, parent: u64, body: &mut Body<'_>, with_flags: bool) -> Reply {
        self.require_writable()?;
        let new_parent = body.u64()?;
        let flags = if with_flags {
            let flags = body.u32()?;
            body.skip(4)?;
            flags
        } else {
            0
        };
        let old_name = body.name()?;
        let new_name = body.name()?;
        if flags & !RENAME_NOREPLACE != 0 {
            // RENAME_EXCHANGE and RENAME_WHITEOUT are not offered.
            return Err(EINVAL);
        }
        let (old_relative, old_host) = self.child(parent, old_name)?;
        let (new_relative, new_host) = self.child(new_parent, new_name)?;
        if flags & RENAME_NOREPLACE != 0 && fs::symlink_metadata(&new_host).is_ok() {
            return Err(EEXIST);
        }
        fs::rename(&old_host, &new_host).map_err(|error| errno(&error))?;
        if old_relative == new_relative {
            return Ok(Vec::new());
        }
        self.detach(&new_relative);
        // Move the renamed node and everything beneath it.
        let moved: Vec<(PathBuf, u64)> = self
            .by_path
            .iter()
            .filter(|(path, _)| path.starts_with(&old_relative))
            .map(|(path, node)| (path.clone(), *node))
            .collect();
        for (path, node) in moved {
            self.by_path.remove(&path);
            let suffix = path
                .strip_prefix(&old_relative)
                .expect("filtered by prefix");
            let renamed = if suffix.as_os_str().is_empty() {
                new_relative.clone()
            } else {
                new_relative.join(suffix)
            };
            self.nodes
                .get_mut(&node)
                .expect("indexed node exists")
                .path
                .clone_from(&renamed);
            self.by_path.insert(renamed, node);
        }
        Ok(Vec::new())
    }

    fn link(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        self.require_writable()?;
        let source = body.u64()?;
        let name = body.name()?;
        let source_host = self.host_path(self.node_path(source)?)?;
        let (relative, host) = self.child(parent, name)?;
        fs::hard_link(&source_host, &host).map_err(|error| errno(&error))?;
        self.entry(relative, &host)
    }

    fn open_reply(&mut self, handle: Handle, keep_cache: bool) -> Vec<u8> {
        let id = self.next_handle;
        self.next_handle += 1;
        self.handles.insert(id, handle);
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&(if keep_cache { FOPEN_KEEP_CACHE } else { 0 }).to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out
    }

    fn options_for(&self, flags: u32) -> std::result::Result<OpenOptions, i32> {
        let mut options = Self::open_options();
        match flags & LINUX_O_ACCMODE {
            LINUX_O_WRONLY => {
                self.require_writable()?;
                options.write(true);
            }
            LINUX_O_RDWR => {
                self.require_writable()?;
                options.read(true).write(true);
            }
            _ => {
                options.read(true);
            }
        }
        Ok(options)
    }

    fn open(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        let flags = body.u32()?;
        let host = self.host_path(self.node_path(node)?)?;
        let file = self
            .options_for(flags)?
            .open(&host)
            .map_err(|error| errno(&error))?;
        if flags & LINUX_O_TRUNC != 0 {
            file.set_len(0).map_err(|error| errno(&error))?;
        }
        // FUSE_AUTO_INVAL_DATA drops cached pages when the file's mtime or
        // size changes, so keeping the page cache across opens is safe.
        Ok(self.open_reply(Handle::File(file), true))
    }

    fn create(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        self.require_writable()?;
        let flags = body.u32()?;
        let mode = body.u32()?;
        let umask = body.u32()?;
        body.skip(4)?; // open_flags
        let name = body.name()?;
        let (relative, host) = self.child(parent, name)?;
        let mut options = self.options_for(flags)?;
        if flags & LINUX_O_ACCMODE == 0 {
            // O_CREAT|O_RDONLY still has to create the file.
            options.write(true);
        }
        if flags & LINUX_O_EXCL != 0 {
            options.create_new(true);
        } else {
            options.create(true).truncate(flags & LINUX_O_TRUNC != 0);
        }
        let file = options
            .mode(mode & !umask & 0o7777)
            .open(&host)
            .map_err(|error| errno(&error))?;
        let mut out = self.entry(relative, &host)?;
        out.extend_from_slice(&self.open_reply(Handle::File(file), true));
        Ok(out)
    }

    fn read(&mut self, body: &mut Body<'_>) -> Reply {
        let handle = body.u64()?;
        let offset = body.u64()?;
        let size = body.u32()?.min(MAX_WRITE) as usize;
        let file = self.file_handle(handle)?;
        let mut data = vec![0_u8; size];
        let mut filled = 0;
        while filled < size {
            match file.read_at(&mut data[filled..], offset + filled as u64) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(errno(&error)),
            }
        }
        data.truncate(filled);
        Ok(data)
    }

    fn write(&mut self, body: &mut Body<'_>) -> Reply {
        let handle = body.u64()?;
        let offset = body.u64()?;
        let size = body.u32()? as usize;
        body.skip(4 + 8 + 4 + 4)?; // write_flags, lock_owner, flags, padding
        let data = body.take(size)?;
        let file = self.file_handle(handle)?;
        file.write_all_at(data, offset)
            .map_err(|error| errno(&error))?;
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(&u32::try_from(size).map_err(|_| EINVAL)?.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        Ok(out)
    }

    fn fsync(&mut self, body: &mut Body<'_>) -> Reply {
        let handle = body.u64()?;
        let datasync = body.u32()? & 1 != 0;
        let file = self.file_handle(handle)?;
        if datasync {
            file.sync_data()
        } else {
            file.sync_all()
        }
        .map_err(|error| errno(&error))?;
        Ok(Vec::new())
    }

    fn statfs(&mut self) -> Reply {
        let stats = host_statvfs(&self.root).map_err(|error| errno(&error))?;
        let mut out = Vec::with_capacity(80);
        for value in [
            stats.blocks,
            stats.free,
            stats.available,
            stats.files,
            stats.free_files,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&stats.block_size.to_le_bytes());
        out.extend_from_slice(&255_u32.to_le_bytes()); // namelen
        out.extend_from_slice(&stats.fragment_size.to_le_bytes());
        out.resize(80, 0);
        Ok(out)
    }

    fn opendir(&mut self, node: u64) -> Reply {
        let relative = self.node_path(node)?.to_owned();
        let host = self.host_path(&relative)?;
        // Prove the directory itself is not a symlink before listing it.
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
            .open(&host)
            .map_err(|error| errno(&error))?;
        let mut entries = vec![
            DirectoryEntry {
                name: OsString::from("."),
                ino: 0,
                kind: 4,
            },
            DirectoryEntry {
                name: OsString::from(".."),
                ino: 0,
                kind: 4,
            },
        ];
        for entry in fs::read_dir(&host).map_err(|error| errno(&error))? {
            let entry = entry.map_err(|error| errno(&error))?;
            let kind = entry.file_type().map_or(0, |kind| {
                use std::os::unix::fs::FileTypeExt;
                if kind.is_dir() {
                    4
                } else if kind.is_file() {
                    8
                } else if kind.is_symlink() {
                    10
                } else if kind.is_fifo() {
                    1
                } else if kind.is_char_device() {
                    2
                } else if kind.is_block_device() {
                    6
                } else if kind.is_socket() {
                    12
                } else {
                    0
                }
            });
            entries.push(DirectoryEntry {
                name: entry.file_name(),
                ino: std::os::unix::fs::DirEntryExt::ino(&entry),
                kind,
            });
        }
        Ok(self.open_reply(Handle::Directory(entries), false))
    }

    fn readdir(&mut self, body: &mut Body<'_>) -> Reply {
        let handle = body.u64()?;
        let offset = usize::try_from(body.u64()?).map_err(|_| EINVAL)?;
        let size = body.u32()? as usize;
        let Some(Handle::Directory(entries)) = self.handles.get(&handle) else {
            return Err(EBADF);
        };
        let mut out = Vec::with_capacity(size.min(64 * 1024));
        for (index, entry) in entries.iter().enumerate().skip(offset) {
            let name = entry.name.as_bytes();
            let record = (24 + name.len()).next_multiple_of(8);
            if out.len() + record > size {
                break;
            }
            out.extend_from_slice(&entry.ino.to_le_bytes());
            out.extend_from_slice(&(index as u64 + 1).to_le_bytes());
            out.extend_from_slice(&u32::try_from(name.len()).map_err(|_| EINVAL)?.to_le_bytes());
            out.extend_from_slice(&entry.kind.to_le_bytes());
            out.extend_from_slice(name);
            out.resize(out.len().next_multiple_of(8), 0);
        }
        Ok(out)
    }

    fn access(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        let mask = body.u32()?;
        if mask & LINUX_W_OK != 0 && self.read_only {
            return Err(EROFS);
        }
        // Existence is the check; the host enforces permissions on use, and
        // the guest kernel checks execute bits itself.
        self.metadata(node)?;
        Ok(Vec::new())
    }
}

fn reply(unique: u64, error: i32, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(OUT_HEADER + payload.len()).expect("FUSE reply fits u32");
    let mut out = Vec::with_capacity(OUT_HEADER + payload.len());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&error.to_le_bytes());
    out.extend_from_slice(&unique.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Translate a macOS errno into the Linux value the guest expects. The
/// classic values 1-34 agree; most later ones differ.
fn errno(error: &io::Error) -> i32 {
    match error.raw_os_error() {
        Some(code @ 1..=34) => code,
        Some(35) => 11,       // EAGAIN
        Some(36) => 115,      // EINPROGRESS
        Some(45 | 102) => 95, // ENOTSUP, EOPNOTSUPP
        Some(60) => 110,      // ETIMEDOUT
        Some(62) => 40,       // ELOOP (O_NOFOLLOW_ANY met a symlink)
        Some(63) => 36,       // ENAMETOOLONG
        Some(66) => 39,       // ENOTEMPTY
        Some(69) => 122,      // EDQUOT
        Some(78) => 38,       // ENOSYS
        Some(84) => 75,       // EOVERFLOW
        Some(89) => 125,      // ECANCELED
        Some(93) => 61,       // ENOATTR -> ENODATA
        _ => EIO,
    }
}

struct VolumeStats {
    blocks: u64,
    free: u64,
    available: u64,
    files: u64,
    free_files: u64,
    block_size: u32,
    fragment_size: u32,
}

#[allow(unsafe_code)]
fn host_statvfs(path: &Path) -> io::Result<VolumeStats> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is NUL-terminated and `stats` points to writable storage
    // of the type statvfs(3) fills.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: statvfs returned success, so the structure is initialized.
    let stats = unsafe { stats.assume_init() };
    Ok(VolumeStats {
        blocks: u64::from(stats.f_blocks),
        free: u64::from(stats.f_bfree),
        available: u64::from(stats.f_bavail),
        files: u64::from(stats.f_files),
        free_files: u64::from(stats.f_ffree),
        block_size: u32::try_from(stats.f_bsize).unwrap_or(4096),
        fragment_size: u32::try_from(stats.f_frsize).unwrap_or(4096),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(opcode: u32, node: u64, body: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let length = u32::try_from(IN_HEADER + body.len()).unwrap();
        bytes.extend_from_slice(&length.to_le_bytes());
        bytes.extend_from_slice(&opcode.to_le_bytes());
        bytes.extend_from_slice(&7_u64.to_le_bytes());
        bytes.extend_from_slice(&node.to_le_bytes());
        bytes.resize(IN_HEADER, 0);
        bytes.extend_from_slice(body);
        bytes
    }

    fn call(server: &mut FuseServer, opcode: u32, node: u64, body: &[u8]) -> Reply {
        let out = server.handle(&request(opcode, node, body)).expect("reply");
        let error = i32::from_le_bytes(out[4..8].try_into().unwrap());
        assert_eq!(
            u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize,
            out.len()
        );
        if error == 0 {
            Ok(out[OUT_HEADER..].to_vec())
        } else {
            Err(-error)
        }
    }

    fn name(value: &str) -> Vec<u8> {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        bytes
    }

    fn u64_at(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    fn create(server: &mut FuseServer, parent: u64, file: &str) -> (u64, u64) {
        let mut body = Vec::new();
        for value in [LINUX_O_RDWR, 0o644, 0o022, 0] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.extend_from_slice(&name(file));
        let out = call(server, CREATE, parent, &body).unwrap();
        (u64_at(&out, 0), u64_at(&out, 128))
    }

    fn io_body(handle: u64, offset: u64, size: u32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&handle.to_le_bytes());
        body.extend_from_slice(&offset.to_le_bytes());
        body.extend_from_slice(&size.to_le_bytes());
        body.resize(40, 0);
        body
    }

    fn server(read_only: bool) -> (tempfile::TempDir, FuseServer) {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap().join("share");
        fs::create_dir(&root).unwrap();
        (directory, FuseServer::new(root, read_only))
    }

    #[test]
    fn negotiates_init_within_the_guest_version() {
        let (_directory, mut server) = server(false);
        let mut body = Vec::new();
        for value in [
            7_u32,
            44,
            128 * 1024,
            FUSE_ASYNC_READ | FUSE_MAX_PAGES | (1 << 30),
        ] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.resize(64, 0);
        let out = call(&mut server, INIT, 0, &body).unwrap();
        assert_eq!(out.len(), 64);
        assert_eq!(u32::from_le_bytes(out[0..4].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()), 31);
        assert_eq!(
            u32::from_le_bytes(out[12..16].try_into().unwrap()),
            FUSE_ASYNC_READ | FUSE_MAX_PAGES
        );
    }

    #[test]
    fn creates_writes_reads_and_lists_files() {
        let (_directory, mut server) = server(false);
        let (node, handle) = create(&mut server, ROOT_NODE, "save.dat");
        let mut write = io_body(handle, 0, 5);
        write.extend_from_slice(b"hello");
        let out = call(&mut server, WRITE, node, &write).unwrap();
        assert_eq!(u32::from_le_bytes(out[0..4].try_into().unwrap()), 5);
        assert_eq!(
            call(&mut server, READ, node, &io_body(handle, 1, 64)).unwrap(),
            b"ello"
        );
        assert_eq!(fs::read(server.root.join("save.dat")).unwrap(), b"hello");

        let mut mkdir = Vec::new();
        mkdir.extend_from_slice(&0o755_u32.to_le_bytes());
        mkdir.extend_from_slice(&0o022_u32.to_le_bytes());
        mkdir.extend_from_slice(&name("Saves"));
        call(&mut server, MKDIR, ROOT_NODE, &mkdir).unwrap();

        let opened = call(&mut server, OPENDIR, ROOT_NODE, &[0; 8]).unwrap();
        let listing = call(
            &mut server,
            READDIR,
            ROOT_NODE,
            &io_body(u64_at(&opened, 0), 0, 4096),
        )
        .unwrap();
        let mut names = Vec::new();
        let mut offset = 0;
        while offset < listing.len() {
            let length = u32::from_le_bytes(listing[offset + 16..offset + 20].try_into().unwrap());
            names.push(
                String::from_utf8(listing[offset + 24..offset + 24 + length as usize].to_vec())
                    .unwrap(),
            );
            offset += (24 + length as usize).next_multiple_of(8);
        }
        names.sort();
        assert_eq!(names, [".", "..", "Saves", "save.dat"]);
        // Resuming after the last entry returns nothing more.
        assert!(
            call(
                &mut server,
                READDIR,
                ROOT_NODE,
                &io_body(u64_at(&opened, 0), 4, 4096)
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn rename_moves_nodes_beneath_the_renamed_directory() {
        let (_directory, mut server) = server(false);
        fs::create_dir_all(server.root.join("game/data")).unwrap();
        fs::write(server.root.join("game/data/level.pak"), b"pak").unwrap();
        let game = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("game")).unwrap(),
            0,
        );
        let data = u64_at(&call(&mut server, LOOKUP, game, &name("data")).unwrap(), 0);
        let level = u64_at(
            &call(&mut server, LOOKUP, data, &name("level.pak")).unwrap(),
            0,
        );

        let mut rename = ROOT_NODE.to_le_bytes().to_vec();
        rename.extend_from_slice(&name("game"));
        rename.extend_from_slice(&name("renamed"));
        call(&mut server, RENAME, ROOT_NODE, &rename).unwrap();

        let attr = call(&mut server, GETATTR, level, &[0; 16]).unwrap();
        assert_eq!(u64_at(&attr, 16 + 8), 3, "size of the moved file");
        assert_eq!(
            server.nodes[&level].path,
            Path::new("renamed/data/level.pak")
        );
    }

    #[test]
    fn refuses_to_follow_symlinks_out_of_the_share() {
        let (directory, mut server) = server(false);
        let outside = fs::canonicalize(directory.path()).unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret"), b"x").unwrap();

        let mut symlink = name("escape");
        symlink.extend_from_slice(&name(outside.to_str().unwrap()));
        let link = u64_at(&call(&mut server, SYMLINK, ROOT_NODE, &symlink).unwrap(), 0);
        assert_eq!(
            call(&mut server, READLINK, link, &[]).unwrap(),
            outside.as_os_str().as_bytes()
        );
        // Neither a lookup through the link nor opening it reaches the target.
        assert_eq!(call(&mut server, LOOKUP, link, &name("secret")), Err(40));
        assert_eq!(call(&mut server, OPEN, link, &[0; 8]), Err(40));
        assert_eq!(call(&mut server, OPENDIR, link, &[0; 8]), Err(40));
        for bad in ["..", ".", "a/b"] {
            assert_eq!(
                call(&mut server, LOOKUP, ROOT_NODE, &name(bad)),
                Err(EINVAL)
            );
        }
    }

    #[test]
    fn a_replaced_parent_directory_cannot_redirect_a_stale_node() {
        let (directory, mut server) = server(false);
        fs::create_dir(server.root.join("dir")).unwrap();
        fs::write(server.root.join("dir/file"), b"x").unwrap();
        let dir = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("dir")).unwrap(),
            0,
        );
        let file = u64_at(&call(&mut server, LOOKUP, dir, &name("file")).unwrap(), 0);
        // The host side swaps the directory for a symlink to elsewhere.
        let outside = fs::canonicalize(directory.path()).unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), b"secret").unwrap();
        fs::rename(server.root.join("dir"), server.root.join("old")).unwrap();
        std::os::unix::fs::symlink(&outside, server.root.join("dir")).unwrap();
        assert_eq!(call(&mut server, GETATTR, file, &[0; 16]), Err(40));
        assert_eq!(call(&mut server, OPEN, file, &[0; 8]), Err(40));
    }

    #[test]
    fn read_only_shares_refuse_changes_and_report_no_write_bits() {
        let (_directory, mut server) = server(true);
        fs::write(server.root.join("game.exe"), b"MZ").unwrap();
        let entry = call(&mut server, LOOKUP, ROOT_NODE, &name("game.exe")).unwrap();
        let mode = u32::from_le_bytes(entry[40 + 60..40 + 64].try_into().unwrap());
        assert_eq!(mode & 0o222, 0);
        let node = u64_at(&entry, 0);
        assert_eq!(
            call(&mut server, OPEN, node, &LINUX_O_RDWR.to_le_bytes()),
            Err(EROFS)
        );
        assert!(call(&mut server, OPEN, node, &[0; 8]).is_ok());
        assert_eq!(
            call(&mut server, UNLINK, ROOT_NODE, &name("game.exe")),
            Err(EROFS)
        );
        let mut access = LINUX_W_OK.to_le_bytes().to_vec();
        access.extend_from_slice(&[0; 4]);
        assert_eq!(call(&mut server, ACCESS, node, &access), Err(EROFS));
    }

    #[test]
    fn forget_releases_nodes_and_unlink_detaches_them() {
        let (_directory, mut server) = server(false);
        let (node, _) = create(&mut server, ROOT_NODE, "temp");
        call(&mut server, UNLINK, ROOT_NODE, &name("temp")).unwrap();
        assert_eq!(call(&mut server, GETATTR, node, &[0; 16]), Err(ENOENT));
        // A new file with the same name is a different node.
        let (fresh, _) = create(&mut server, ROOT_NODE, "temp");
        assert_ne!(fresh, node);
        assert!(
            server
                .handle(&request(FORGET, node, &1_u64.to_le_bytes()))
                .is_none()
        );
        assert!(!server.nodes.contains_key(&node));
        assert!(server.nodes.contains_key(&fresh));
    }

    #[test]
    fn translates_macos_errno_values() {
        assert_eq!(errno(&io::Error::from_raw_os_error(libc::ENOTEMPTY)), 39);
        assert_eq!(errno(&io::Error::from_raw_os_error(libc::ELOOP)), 40);
        assert_eq!(errno(&io::Error::from_raw_os_error(libc::ENOENT)), ENOENT);
        assert_eq!(errno(&io::Error::other("no code")), EIO);
    }

    #[test]
    fn exposes_the_tag_and_one_request_queue_in_config_space() {
        let directory = tempfile::tempdir().unwrap();
        let device = FsDevice::new("LimenTestGames", directory.path(), false).unwrap();
        assert_eq!(device.read(0x008, 4).unwrap(), u64::from(DEVICE_ID));
        let tag: Vec<u8> = (0..TAG_BYTES as u64)
            .map(|index| u8::try_from(device.read(0x100 + index, 1).unwrap()).unwrap())
            .take_while(|&byte| byte != 0)
            .collect();
        assert_eq!(tag, b"LimenTestGames");
        assert_eq!(device.read(0x100 + TAG_BYTES as u64, 4).unwrap(), 1);
        assert!(FsDevice::new(&"x".repeat(37), directory.path(), false).is_err());
    }
}
