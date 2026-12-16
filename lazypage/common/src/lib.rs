//! Definitions shared between `lazyd`, `lazysched` and `lazybench`.

use std::ffi::CString;
use std::io;
use std::mem;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

/// Pinned BPF hash map of server thread IDs (`u32` tid -> `u8`).
/// Created by `lazysched` on load; `lazyd` registers its worker threads in it.
pub const SERVERS_MAP_PIN: &str = "/sys/fs/bpf/lazypage_servers";

pub const PAGE_SIZE: usize = 4096;

pub const DEFAULT_SOCKET: &str = "/run/lazyd.sock";

// Socket protocol. A client opens a stream to lazyd and sends a 16-byte
// request header followed by the snapshot name:
//
//   [op u8][name_len u8][pad 6][len u64]
//
// OP_SNAPSHOT: the header carries the read end of a pipe (SCM_RIGHTS) and the
//   region length. The client vmsplices the region into the pipe. lazyd
//   answers with one i64: 0 or -errno.
// OP_RESTORE: lazyd answers with one i64: the snapshot length or -errno. The
//   client then sends the region's base address (u64) carrying its
//   userfaultfd, and lazyd answers 0 before it starts resolving faults. It
//   stops when the client closes the connection.
pub const OP_SNAPSHOT: u8 = 1;
pub const OP_RESTORE: u8 = 2;
pub const REQ_HDR: usize = 16;

pub fn request(op: u8, name: &str, len: u64) -> Vec<u8> {
    let mut req = vec![0u8; REQ_HDR];
    req[0] = op;
    req[1] = name.len() as u8;
    req[8..16].copy_from_slice(&len.to_ne_bytes());
    req.extend_from_slice(name.as_bytes());
    req
}

/// Sends `data` in one message, optionally attaching a file descriptor.
pub fn send_fd(sock: &UnixStream, data: &[u8], fd: Option<BorrowedFd>) -> io::Result<()> {
    let mut iov = libc::iovec { iov_base: data.as_ptr() as *mut _, iov_len: data.len() };
    let mut control = [0u64; 4];
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    if let Some(fd) = fd {
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = unsafe { libc::CMSG_SPACE(4) } as _;
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(4) as _;
            libc::CMSG_DATA(cmsg).cast::<i32>().write_unaligned(fd.as_raw_fd());
        }
    }
    let n = unsafe { libc::sendmsg(sock.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n as usize != data.len() {
        return Err(io::Error::new(io::ErrorKind::WriteZero, "short sendmsg"));
    }
    Ok(())
}

/// Fills `buf` from one message and returns the file descriptor attached to it, if any.
pub fn recv_fd(sock: &UnixStream, buf: &mut [u8]) -> io::Result<Option<OwnedFd>> {
    let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
    let mut control = [0u64; 4];
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = mem::size_of_val(&control) as _;
    let flags = libc::MSG_CMSG_CLOEXEC | libc::MSG_WAITALL;
    let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, flags) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n as usize != buf.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short recvmsg"));
    }
    let cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    if cmsg.is_null() {
        return Ok(None);
    }
    unsafe {
        if (*cmsg).cmsg_level != libc::SOL_SOCKET || (*cmsg).cmsg_type != libc::SCM_RIGHTS {
            return Ok(None);
        }
        let fd = libc::CMSG_DATA(cmsg).cast::<i32>().read_unaligned();
        Ok(Some(OwnedFd::from_raw_fd(fd)))
    }
}

/// Adds the calling thread to the scheduler's server map. Returns false when
/// `lazysched` has never been loaded (the map is not pinned) or access is denied.
pub fn register_server_thread() -> bool {
    const BPF_MAP_UPDATE_ELEM: libc::c_long = 2;
    const BPF_OBJ_GET: libc::c_long = 7;

    #[repr(C)]
    struct ObjGet {
        pathname: u64,
        bpf_fd: u32,
        file_flags: u32,
    }
    #[repr(C)]
    struct MapElem {
        map_fd: u32,
        pad: u32,
        key: u64,
        value: u64,
        flags: u64,
    }

    let path = CString::new(SERVERS_MAP_PIN).unwrap();
    let get = ObjGet { pathname: path.as_ptr() as u64, bpf_fd: 0, file_flags: 0 };
    let fd = unsafe { libc::syscall(libc::SYS_bpf, BPF_OBJ_GET, &get, mem::size_of::<ObjGet>()) };
    if fd < 0 {
        return false;
    }
    let tid = unsafe { libc::gettid() } as u32;
    let one = 1u8;
    let elem = MapElem {
        map_fd: fd as u32,
        pad: 0,
        key: &tid as *const u32 as u64,
        value: &one as *const u8 as u64,
        flags: 0,
    };
    let r = unsafe {
        libc::syscall(libc::SYS_bpf, BPF_MAP_UPDATE_ELEM, &elem, mem::size_of::<MapElem>())
    };
    unsafe { libc::close(fd as i32) };
    r == 0
}
