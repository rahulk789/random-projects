//! The snapshot socket: stores memory regions clients send (vmsplice into a
//! pipe, spliced into the store) and restores them lazily by resolving the
//! client's page faults through its userfaultfd.

use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::thread;

use anyhow::{bail, Context, Result};
use lazypage_common::{recv_fd, OP_RESTORE, OP_SNAPSHOT, PAGE_SIZE, REQ_HDR};

use crate::store::{Extent, Store};

const UFFD_EVENT_PAGEFAULT: u8 = 0x12;
/// _IOWR(0xAA, 0x03, struct uffdio_copy)
const UFFDIO_COPY: libc::c_ulong = 0xC028_AA03;

#[repr(C)]
struct UffdioCopy {
    dst: u64,
    src: u64,
    len: u64,
    mode: u64,
    copy: i64,
}

pub fn spawn_listener(socket: &Path, store: Arc<Store>) -> Result<()> {
    let _ = fs::remove_file(socket);
    let listener = UnixListener::bind(socket)
        .with_context(|| format!("binding {}", socket.display()))?;
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let store = store.clone();
            thread::spawn(move || {
                if let Err(e) = client(conn, &store) {
                    eprintln!("snapshot client: {e:#}");
                }
            });
        }
    });
    Ok(())
}

fn reply(conn: &mut UnixStream, value: i64) -> io::Result<()> {
    conn.write_all(&value.to_ne_bytes())
}

fn client(mut conn: UnixStream, store: &Store) -> Result<()> {
    let mut hdr = [0u8; REQ_HDR];
    let fd = recv_fd(&conn, &mut hdr)?;
    let mut name = vec![0u8; hdr[1] as usize];
    conn.read_exact(&mut name)?;
    let name = String::from_utf8(name).context("snapshot name")?;
    let len = u64::from_ne_bytes(hdr[8..16].try_into().unwrap());

    match hdr[0] {
        OP_SNAPSHOT => {
            let pipe = fd.context("snapshot request without a pipe")?;
            match store.add_snapshot(&name, pipe, len) {
                Ok(()) => reply(&mut conn, 0)?,
                Err(e) => {
                    reply(&mut conn, -(libc::EIO as i64))?;
                    return Err(e);
                }
            }
            println!("snapshot {name}: stored {len} bytes");
            Ok(())
        }
        OP_RESTORE => {
            let Some(extent) = store.snapshot(&name) else {
                reply(&mut conn, -(libc::ENOENT as i64))?;
                bail!("no snapshot named {name}");
            };
            reply(&mut conn, extent.len as i64)?;

            let mut base = [0u8; 8];
            let uffd = recv_fd(&conn, &mut base)?.context("restore request without a userfaultfd")?;
            reply(&mut conn, 0)?;
            let faults = serve_faults(uffd, &conn, u64::from_ne_bytes(base), extent, store)?;
            println!("restore {name}: client gone after {faults} faults");
            Ok(())
        }
        op => bail!("unknown request {op}"),
    }
}

/// Resolves page faults for the region at `base` until the client closes
/// `conn` or its address space goes away. Returns the number of faults served.
fn serve_faults(uffd: OwnedFd, conn: &UnixStream, base: u64, extent: Extent, store: &Store) -> Result<u64> {
    lazypage_common::register_server_thread();
    // A blocking read on a userfaultfd is not woken when its process exits,
    // so wait with poll and watch the connection for the hangup as well.
    unsafe { libc::fcntl(uffd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    let mut fds = [
        libc::pollfd { fd: uffd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: conn.as_raw_fd(), events: libc::POLLIN, revents: 0 },
    ];
    let page = PAGE_SIZE as u64;
    let mut buf = [0u8; PAGE_SIZE];
    // struct uffd_msg: event u8 at 0, pagefault.address u64 at 16.
    let mut msg = [0u8; 32];
    let mut faults = 0;

    loop {
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            continue; // EINTR
        }
        if fds[1].revents != 0 || fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            return Ok(faults);
        }
        let n = unsafe { libc::read(uffd.as_raw_fd(), msg.as_mut_ptr().cast(), msg.len()) };
        if n < 0 {
            match io::Error::last_os_error().raw_os_error() {
                Some(libc::EINTR | libc::EAGAIN) => continue,
                _ => return Ok(faults),
            }
        }
        if n != msg.len() as isize {
            return Ok(faults);
        }
        if msg[0] != UFFD_EVENT_PAGEFAULT {
            continue;
        }
        let addr = u64::from_ne_bytes(msg[16..24].try_into().unwrap()) & !(page - 1);
        let off = addr.wrapping_sub(base);
        if off >= extent.len {
            bail!("fault at {addr:#x} is outside the region");
        }
        // The last page of a snapshot may be partial; the rest stays zero.
        let n = (extent.len - off).min(page) as usize;
        buf[n..].fill(0);
        store.read_at(extent.offset + off, &mut buf[..n])?;

        let mut copy = UffdioCopy { dst: addr, src: buf.as_ptr() as u64, len: page, mode: 0, copy: 0 };
        if unsafe { libc::ioctl(uffd.as_raw_fd(), UFFDIO_COPY, &mut copy) } < 0 {
            let e = io::Error::last_os_error();
            // EEXIST: another thread's fault on the same page was already resolved.
            if e.raw_os_error() != Some(libc::EEXIST) {
                return Err(e).context("UFFDIO_COPY");
            }
        }
        faults += 1;
    }
}
