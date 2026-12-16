//! FUSE over io_uring: one ring and one thread per CPU.
//!
//! Each ring entry owns a header buffer (struct fuse_uring_req_header) and a
//! payload buffer. REGISTER hands both to the kernel; its completion means a
//! request has been written into them. COMMIT_AND_FETCH returns the reply in
//! the same buffers and waits for the next request.

use std::fs;
use std::io;
use std::mem;
use std::os::fd::RawFd;
use std::sync::Arc;
use std::thread;

use anyhow::{bail, Context, Result};
use io_uring::{cqueue, opcode, squeue, IoUring};

use crate::fuse::{self, Reply, MAX_BODY};
use crate::store::Store;

/// Ring entries (concurrent requests) per queue.
const DEPTH: usize = 8;

const CMD_REGISTER: u32 = 1;
const CMD_COMMIT_AND_FETCH: u32 = 2;

// struct fuse_uring_req_header: in_out[128], op_in[128], fuse_uring_ent_in_out.
const HDR_SIZE: usize = 288;
const OP_IN: usize = 128;
const ENT_COMMIT_ID: usize = 264;
const ENT_PAYLOAD_SZ: usize = 272;

struct Entry {
    hdr: Vec<u8>,
    payload: Vec<u8>,
    iov: Box<[libc::iovec; 2]>,
}

impl Entry {
    fn new() -> Self {
        let mut hdr = vec![0u8; HDR_SIZE];
        let mut payload = vec![0u8; MAX_BODY];
        let iov = Box::new([
            libc::iovec { iov_base: hdr.as_mut_ptr().cast(), iov_len: hdr.len() },
            libc::iovec { iov_base: payload.as_mut_ptr().cast(), iov_len: payload.len() },
        ]);
        Entry { hdr, payload, iov }
    }

    /// Replaces the request in the buffers with its reply.
    fn process(&mut self, store: &Store) {
        let opcode = fuse::u32_at(&self.hdr, 4);
        let unique = fuse::u64_at(&self.hdr, 8);
        let nodeid = fuse::u64_at(&self.hdr, 16);
        let payload_sz = (fuse::u32_at(&self.hdr, ENT_PAYLOAD_SZ) as usize).min(self.payload.len());

        let mut op_in = [0u8; 128];
        op_in.copy_from_slice(&self.hdr[OP_IN..OP_IN + 128]);
        // The reply overwrites the payload, so the only input we read from it
        // (LOOKUP's name) is copied out first.
        let data = if opcode == fuse::LOOKUP { self.payload[..payload_sz].to_vec() } else { Vec::new() };

        let (len, err) = match fuse::handle(store, opcode, nodeid, &op_in, &data, &mut self.payload) {
            Reply::Data(n) => (n, 0),
            Reply::Err(e) => (0, -e),
            Reply::None => (0, -libc::ENOSYS),
        };
        self.hdr[0..4].copy_from_slice(&((fuse::OUT_HDR + len) as u32).to_ne_bytes());
        self.hdr[4..8].copy_from_slice(&err.to_ne_bytes());
        self.hdr[8..16].copy_from_slice(&unique.to_ne_bytes());
        self.hdr[ENT_PAYLOAD_SZ..ENT_PAYLOAD_SZ + 4].copy_from_slice(&(len as u32).to_ne_bytes());
    }

    /// Builds the IORING_OP_URING_CMD submission for this entry. The io-uring
    /// crate's UringCmd80 cannot set `addr`/`len`, which FUSE uses for the
    /// iovec pair, so the 128-byte SQE is laid out by hand.
    fn sqe(&self, fd: RawFd, cmd: u32, index: usize, qid: u16) -> squeue::Entry128 {
        let mut raw = [0u8; 128];
        raw[0] = opcode::UringCmd80::CODE;
        raw[4..8].copy_from_slice(&fd.to_ne_bytes());
        raw[8..12].copy_from_slice(&cmd.to_ne_bytes());
        raw[16..24].copy_from_slice(&(self.iov.as_ptr() as u64).to_ne_bytes());
        raw[24..28].copy_from_slice(&2u32.to_ne_bytes());
        raw[32..40].copy_from_slice(&(index as u64).to_ne_bytes());
        // struct fuse_uring_cmd_req in the command area: flags, commit_id, qid.
        if cmd == CMD_COMMIT_AND_FETCH {
            raw[56..64].copy_from_slice(&self.hdr[ENT_COMMIT_ID..ENT_COMMIT_ID + 8]);
        }
        raw[64..66].copy_from_slice(&qid.to_ne_bytes());
        unsafe { mem::transmute::<[u8; 128], squeue::Entry128>(raw) }
    }
}

/// The kernel expects one queue per possible CPU.
fn possible_cpus() -> Result<usize> {
    let s = fs::read_to_string("/sys/devices/system/cpu/possible")?;
    let last = s.trim().rsplit([',', '-']).next().context("empty cpu list")?;
    Ok(last.parse::<usize>()? + 1)
}

fn pin(cpu: usize) {
    unsafe {
        let mut set: libc::cpu_set_t = mem::zeroed();
        libc::CPU_SET(cpu, &mut set);
        libc::sched_setaffinity(0, mem::size_of::<libc::cpu_set_t>(), &set);
    }
}

fn queue(fd: RawFd, qid: usize, store: &Store) -> Result<()> {
    pin(qid);
    lazypage_common::register_server_thread();

    let mut ring: IoUring<squeue::Entry128, cqueue::Entry> =
        IoUring::builder().build(DEPTH as u32).context("io_uring setup")?;
    let mut entries: Vec<Entry> = (0..DEPTH).map(|_| Entry::new()).collect();
    for (i, e) in entries.iter().enumerate() {
        let sqe = e.sqe(fd, CMD_REGISTER, i, qid as u16);
        unsafe { ring.submission().push(&sqe) }.ok().context("submission queue full")?;
    }

    loop {
        if let Err(e) = ring.submit_and_wait(1) {
            if e.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(e).context("io_uring submit");
        }
        let done: Vec<(usize, i32)> =
            ring.completion().map(|c| (c.user_data() as usize, c.result())).collect();
        for (i, res) in done {
            if res == -libc::ENOTCONN {
                return Ok(()); // unmounted
            }
            if res < 0 {
                bail!("entry {i}: {}", io::Error::from_raw_os_error(-res));
            }
            let e = &mut entries[i];
            e.process(store);
            let sqe = e.sqe(fd, CMD_COMMIT_AND_FETCH, i, qid as u16);
            unsafe { ring.submission().push(&sqe) }.ok().context("submission queue full")?;
        }
    }
}

/// Starts the queue threads. Returns the number of queues.
pub fn spawn(fd: RawFd, store: &Arc<Store>) -> Result<usize> {
    let cpus = possible_cpus()?;
    for qid in 0..cpus {
        let store = store.clone();
        thread::Builder::new().name(format!("lazyd-q{qid}")).spawn(move || {
            if let Err(e) = queue(fd, qid, &store) {
                eprintln!("fuse queue {qid}: {e:#}");
            }
        })?;
    }
    Ok(cpus)
}
