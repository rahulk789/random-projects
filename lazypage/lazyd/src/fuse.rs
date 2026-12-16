//! The FUSE protocol for a read-only filesystem, and the /dev/fuse request loop.
//!
//! `handle` is transport-independent: the /dev/fuse loop here and the
//! io_uring queues in `uring.rs` both call it.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::Arc;

use anyhow::{bail, Result};

use crate::store::{Inode, Kind, Store};
use crate::uring;

/// Largest reply body. Also the io_uring payload buffer size.
pub const MAX_BODY: usize = 1 << 20;
pub const IN_HDR: usize = 40;
pub const OUT_HDR: usize = 16;

/// The store never changes under a mount, so the kernel may cache for a long time.
const TTL: u64 = 86400;

pub const LOOKUP: u32 = 1;
const FORGET: u32 = 2;
const GETATTR: u32 = 3;
const READLINK: u32 = 5;
const OPEN: u32 = 14;
const READ: u32 = 15;
const STATFS: u32 = 17;
const RELEASE: u32 = 18;
const FLUSH: u32 = 25;
const INIT: u32 = 26;
const OPENDIR: u32 = 27;
const READDIR: u32 = 28;
const RELEASEDIR: u32 = 29;
const INTERRUPT: u32 = 36;
const DESTROY: u32 = 38;
const BATCH_FORGET: u32 = 42;
const READDIRPLUS: u32 = 44;

const FUSE_ASYNC_READ: u32 = 1 << 0;
const FUSE_DO_READDIRPLUS: u32 = 1 << 13;
const FUSE_READDIRPLUS_AUTO: u32 = 1 << 14;
const FUSE_PARALLEL_DIROPS: u32 = 1 << 18;
const FUSE_MAX_PAGES: u32 = 1 << 22;
const FUSE_CACHE_SYMLINKS: u32 = 1 << 23;
const FUSE_INIT_EXT: u32 = 1 << 30;
/// Bit 41 of the 64-bit flag word, so bit 9 of flags2.
const FUSE_OVER_IO_URING: u32 = 1 << 9;

const FOPEN_KEEP_CACHE: u32 = 1 << 1;
const FOPEN_CACHE_DIR: u32 = 1 << 3;

const ENTRY_OUT: usize = 128;
const DIRENT: usize = 24;

pub enum Reply {
    /// Success; the body is the first `n` bytes of the output buffer.
    Data(usize),
    Err(i32),
    /// The request takes no reply (forget, interrupt).
    None,
}

pub fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_ne_bytes(b[off..off + 4].try_into().unwrap())
}

pub fn u64_at(b: &[u8], off: usize) -> u64 {
    u64::from_ne_bytes(b[off..off + 8].try_into().unwrap())
}

struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl Writer<'_> {
    fn bytes(&mut self, b: &[u8]) {
        self.buf[self.pos..self.pos + b.len()].copy_from_slice(b);
        self.pos += b.len();
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_ne_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_ne_bytes());
    }
    fn zeros(&mut self, n: usize) {
        self.buf[self.pos..self.pos + n].fill(0);
        self.pos += n;
    }
    fn align8(&mut self) {
        self.zeros(self.pos.next_multiple_of(8) - self.pos);
    }

    /// struct fuse_attr, 88 bytes.
    fn attr(&mut self, ino: u64, i: &Inode) {
        self.u64(ino);
        self.u64(i.size);
        self.u64(i.size.div_ceil(512));
        for _ in 0..3 {
            self.u64(i.mtime as u64);
        }
        self.zeros(12);
        self.u32(i.mode);
        self.u32(if matches!(i.kind, Kind::Dir { .. }) { 2 } else { 1 });
        self.u32(i.uid);
        self.u32(i.gid);
        self.u32(0);
        self.u32(4096);
        self.u32(0);
    }

    /// struct fuse_entry_out, 128 bytes.
    fn entry(&mut self, ino: u64, i: &Inode) {
        self.u64(ino);
        self.u64(0);
        self.u64(TTL);
        self.u64(TTL);
        self.zeros(8);
        self.attr(ino, i);
    }
}

/// Handles one request. `hdr` is the opcode's fixed argument struct, `data`
/// what follows it (only LOOKUP's name is used). The reply body goes in `out`.
pub fn handle(store: &Store, opcode: u32, nodeid: u64, hdr: &[u8], data: &[u8], out: &mut [u8]) -> Reply {
    let mut w = Writer { buf: out, pos: 0 };
    match opcode {
        FORGET | BATCH_FORGET | INTERRUPT => return Reply::None,
        RELEASE | RELEASEDIR | FLUSH | DESTROY => return Reply::Data(0),
        STATFS => {
            // struct fuse_kstatfs: only bsize, namelen and frsize are non-zero.
            w.zeros(40);
            w.u32(4096);
            w.u32(255);
            w.u32(4096);
            w.zeros(28);
            return Reply::Data(w.pos);
        }
        _ => {}
    }

    let Some(inode) = store.inode(nodeid) else {
        return Reply::Err(libc::ENOENT);
    };
    match (opcode, &inode.kind) {
        (LOOKUP, Kind::Dir { entries }) => {
            let name = data.split(|&b| b == 0).next().unwrap_or(&[]);
            let Ok(pos) = entries.binary_search_by(|(n, _)| n.as_bytes().cmp(name)) else {
                return Reply::Err(libc::ENOENT);
            };
            let ino = entries[pos].1;
            let Some(child) = store.inode(ino) else {
                return Reply::Err(libc::EIO);
            };
            w.entry(ino, child);
        }
        (LOOKUP, _) => return Reply::Err(libc::ENOTDIR),
        (GETATTR, _) => {
            w.u64(TTL);
            w.zeros(8);
            w.attr(nodeid, inode);
        }
        (READLINK, Kind::Symlink { target }) => w.bytes(target.as_bytes()),
        (OPEN, Kind::File { .. }) => {
            w.u64(0);
            w.u32(FOPEN_KEEP_CACHE);
            w.u32(0);
        }
        (OPENDIR, Kind::Dir { .. }) => {
            w.u64(0);
            w.u32(FOPEN_KEEP_CACHE | FOPEN_CACHE_DIR);
            w.u32(0);
        }
        (READ, Kind::File { offset }) => {
            if hdr.len() < 20 {
                return Reply::Err(libc::EINVAL);
            }
            let pos = u64_at(hdr, 8);
            let want = u32_at(hdr, 16) as u64;
            let n = want.min(inode.size.saturating_sub(pos)).min(w.buf.len() as u64) as usize;
            if let Err(e) = store.read_at(offset + pos, &mut w.buf[..n]) {
                return Reply::Err(e.raw_os_error().unwrap_or(libc::EIO));
            }
            w.pos = n;
        }
        (READDIR | READDIRPLUS, Kind::Dir { entries }) => {
            if hdr.len() < 20 {
                return Reply::Err(libc::EINVAL);
            }
            let plus = opcode == READDIRPLUS;
            let start = u64_at(hdr, 8) as usize;
            let limit = (u32_at(hdr, 16) as usize).min(w.buf.len());
            for (i, (name, ino)) in entries.iter().enumerate().skip(start) {
                let Some(child) = store.inode(*ino) else { continue };
                let len = (DIRENT + name.len()).next_multiple_of(8) + if plus { ENTRY_OUT } else { 0 };
                if w.pos + len > limit {
                    break;
                }
                if plus {
                    w.entry(*ino, child);
                }
                // struct fuse_dirent: ino, off (cookie of the next entry), namelen, type, name.
                w.u64(*ino);
                w.u64(i as u64 + 1);
                w.u32(name.len() as u32);
                w.u32((child.mode >> 12) & 0xf);
                w.bytes(name.as_bytes());
                w.align8();
            }
        }
        (OPEN | READ, Kind::Dir { .. }) => return Reply::Err(libc::EISDIR),
        (OPENDIR | READDIR | READDIRPLUS, _) => return Reply::Err(libc::ENOTDIR),
        (READLINK, _) => return Reply::Err(libc::EINVAL),
        _ => return Reply::Err(libc::ENOSYS),
    }
    Reply::Data(w.pos)
}

/// Answers FUSE_INIT. Returns the body length and whether io_uring was negotiated.
fn init(body: &[u8], out: &mut [u8], want_uring: bool) -> Result<(usize, bool)> {
    if body.len() < 16 || u32_at(body, 0) != 7 {
        bail!("unsupported FUSE protocol");
    }
    let minor = u32_at(body, 4);
    let offered = u32_at(body, 12);
    let offered2 = if offered & FUSE_INIT_EXT != 0 && body.len() >= 20 { u32_at(body, 16) } else { 0 };

    let flags = offered
        & (FUSE_ASYNC_READ
            | FUSE_DO_READDIRPLUS
            | FUSE_READDIRPLUS_AUTO
            | FUSE_PARALLEL_DIROPS
            | FUSE_MAX_PAGES
            | FUSE_CACHE_SYMLINKS
            | FUSE_INIT_EXT);
    let uring = want_uring && offered2 & FUSE_OVER_IO_URING != 0;
    let flags2 = if uring { FUSE_OVER_IO_URING } else { 0 };

    // struct fuse_init_out, 64 bytes.
    let mut w = Writer { buf: out, pos: 0 };
    w.u32(7);
    w.u32(minor);
    w.u32(u32_at(body, 8)); // max_readahead
    w.u32(flags);
    w.bytes(&64u16.to_ne_bytes()); // max_background
    w.bytes(&48u16.to_ne_bytes()); // congestion_threshold
    w.u32(4096); // max_write: nothing is ever written
    w.u32(1); // time_gran
    w.bytes(&((MAX_BODY / 4096) as u16).to_ne_bytes()); // max_pages
    w.zeros(2);
    w.u32(flags2);
    w.zeros(64 - w.pos);
    Ok((w.pos, uring))
}

fn send(fd: RawFd, out: &mut [u8], unique: u64, reply: Reply) {
    let (len, err) = match reply {
        Reply::Data(n) => (OUT_HDR + n, 0),
        Reply::Err(e) => (OUT_HDR, -e),
        Reply::None => return,
    };
    out[0..4].copy_from_slice(&(len as u32).to_ne_bytes());
    out[4..8].copy_from_slice(&err.to_ne_bytes());
    out[8..16].copy_from_slice(&unique.to_ne_bytes());
    let n = unsafe { libc::write(fd, out.as_ptr().cast(), len) };
    if n < 0 {
        let e = io::Error::last_os_error();
        // ENOENT: the request was interrupted and no longer exists.
        if e.raw_os_error() != Some(libc::ENOENT) {
            eprintln!("fuse reply: {e}");
        }
    }
}

/// Serves requests from /dev/fuse until the filesystem is unmounted. If the
/// kernel offers io_uring, starts the per-CPU queues after FUSE_INIT; this
/// loop then only sees what the kernel still sends here (forgets, interrupts).
pub fn serve(fuse: OwnedFd, store: Arc<Store>, want_uring: bool) -> Result<()> {
    let fd = fuse.as_raw_fd();
    lazypage_common::register_server_thread();
    let mut inbuf = vec![0u8; 1 << 16];
    let mut out = vec![0u8; OUT_HDR + MAX_BODY];

    loop {
        let n = unsafe { libc::read(fd, inbuf.as_mut_ptr().cast(), inbuf.len()) };
        if n < 0 {
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR | libc::ENOENT | libc::EAGAIN) => continue,
                Some(libc::ENODEV) => return Ok(()),
                _ => return Err(e.into()),
            }
        }
        let n = n as usize;
        if n < IN_HDR {
            bail!("short FUSE request");
        }
        let opcode = u32_at(&inbuf, 4);
        let unique = u64_at(&inbuf, 8);
        let nodeid = u64_at(&inbuf, 16);
        let body = &inbuf[IN_HDR..n];

        if opcode == INIT {
            let (len, uring) = init(body, &mut out[OUT_HDR..], want_uring)?;
            send(fd, &mut out, unique, Reply::Data(len));
            if uring {
                let queues = uring::spawn(fd, &store)?;
                println!("fuse: io_uring, {queues} queues");
            } else {
                println!("fuse: /dev/fuse");
            }
            continue;
        }

        let (hdr, data) = if opcode == LOOKUP { (&[][..], body) } else { (body, &[][..]) };
        let reply = handle(&store, opcode, nodeid, hdr, data, &mut out[OUT_HDR..]);
        send(fd, &mut out, unique, reply);
    }
}
