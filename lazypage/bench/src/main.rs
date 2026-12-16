//! lazybench: the client side of lazyd. Reads files from the mount, sends a
//! memory snapshot, or restores one lazily, and reports latency percentiles.
//! `--hogs` adds CPU contention.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use lazypage_common::{request, send_fd, OP_RESTORE, OP_SNAPSHOT, PAGE_SIZE};

const UFFD_USER_MODE_ONLY: libc::c_int = 1;
/// _IOWR(0xAA, 0x3F, struct uffdio_api)
const UFFDIO_API: libc::c_ulong = 0xC018_AA3F;
/// _IOWR(0xAA, 0x00, struct uffdio_register)
const UFFDIO_REGISTER: libc::c_ulong = 0xC020_AA00;
const UFFD_API: u64 = 0xAA;
const UFFDIO_REGISTER_MODE_MISSING: u64 = 1;

#[repr(C)]
struct UffdioApi {
    api: u64,
    features: u64,
    ioctls: u64,
}

#[repr(C)]
struct UffdioRegister {
    start: u64,
    len: u64,
    mode: u64,
    ioctls: u64,
}

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// CPU-hog threads to run alongside the workload.
    #[arg(long, default_value_t = 0, global = true)]
    hogs: usize,
    /// lazyd's snapshot socket.
    #[arg(long, default_value = lazypage_common::DEFAULT_SOCKET, global = true)]
    socket: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Walk a lazyd mount and read every file.
    Files {
        mount: PathBuf,
        /// Only stat each entry, like `ls -lR`.
        #[arg(long)]
        stat_only: bool,
    },
    /// Fill a memory region with a test pattern and send it to lazyd.
    Snapshot {
        name: String,
        /// Region size in MiB.
        #[arg(long, default_value_t = 64)]
        mib: usize,
    },
    /// Restore a snapshot lazily and touch every page.
    Restore { name: String },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    for _ in 0..cli.hogs {
        thread::spawn(|| loop {
            std::hint::spin_loop();
        });
    }
    match cli.cmd {
        Cmd::Files { mount, stat_only } => files(&mount, stat_only),
        Cmd::Snapshot { name, mib } => snapshot(&cli.socket, &name, mib << 20),
        Cmd::Restore { name } => restore(&cli.socket, &name),
    }
}

fn report(what: &str, lat: &mut [Duration], total: Duration) {
    if lat.is_empty() {
        println!("{what}: nothing measured");
        return;
    }
    lat.sort();
    let pct = |p: usize| lat[(lat.len() * p / 100).min(lat.len() - 1)];
    println!(
        "{what}: {} ops in {total:.2?}  p50 {:.1?}  p99 {:.1?}  max {:.1?}",
        lat.len(),
        pct(50),
        pct(99),
        lat[lat.len() - 1]
    );
}

fn files(mount: &Path, stat_only: bool) -> Result<()> {
    let start = Instant::now();
    let mut lat = Vec::new();
    let mut bytes = 0u64;
    let mut buf = vec![0u8; 128 << 10];
    let mut dirs = vec![mount.to_owned()];

    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).with_context(|| dir.display().to_string())? {
            let path = entry?.path();
            let t = Instant::now();
            let meta = fs::symlink_metadata(&path)?;
            if stat_only {
                lat.push(t.elapsed());
            }
            if meta.is_dir() {
                dirs.push(path);
            } else if meta.is_file() && !stat_only {
                let mut f = File::open(&path).with_context(|| path.display().to_string())?;
                loop {
                    let t = Instant::now();
                    let n = f.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    lat.push(t.elapsed());
                    bytes += n as u64;
                }
            }
        }
    }
    let total = start.elapsed();
    report(if stat_only { "stat" } else { "read" }, &mut lat, total);
    if !stat_only {
        println!("{:.1} MiB read", bytes as f64 / (1 << 20) as f64);
    }
    Ok(())
}

fn map_anon(len: usize) -> Result<*mut u8> {
    let p = unsafe {
        libc::mmap(
            ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if p == libc::MAP_FAILED {
        return Err(io::Error::last_os_error()).context("mmap");
    }
    Ok(p.cast())
}

/// Reads lazyd's one-word answer: a length, zero, or -errno.
fn answer(sock: &mut UnixStream) -> Result<u64> {
    let mut b = [0u8; 8];
    sock.read_exact(&mut b).context("lazyd closed the connection")?;
    let v = i64::from_ne_bytes(b);
    if v < 0 {
        bail!("lazyd: {}", io::Error::from_raw_os_error(-v as i32));
    }
    Ok(v as u64)
}

fn connect(socket: &Path) -> Result<UnixStream> {
    UnixStream::connect(socket).with_context(|| format!("connecting to {}", socket.display()))
}

/// Every page starts with its own index, so a restore can be checked.
fn snapshot(socket: &Path, name: &str, len: usize) -> Result<()> {
    let region = map_anon(len)?;
    for page in 0..len / PAGE_SIZE {
        unsafe { region.add(page * PAGE_SIZE).cast::<u64>().write(page as u64) };
    }

    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error()).context("pipe2");
    }
    let (rd, wr) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };

    let mut sock = connect(socket)?;
    send_fd(&sock, &request(OP_SNAPSHOT, name, len as u64), Some(rd.as_fd()))?;
    drop(rd);

    // vmsplice hands the pipe references to our pages instead of copying
    // them; lazyd splices them from the pipe into the store.
    let start = Instant::now();
    let mut sent = 0;
    while sent < len {
        let iov = libc::iovec { iov_base: unsafe { region.add(sent) }.cast(), iov_len: len - sent };
        let n = unsafe { libc::vmsplice(wr.as_raw_fd(), &iov, 1, 0) };
        if n < 0 {
            return Err(io::Error::last_os_error()).context("vmsplice");
        }
        sent += n as usize;
    }
    drop(wr);
    // The pages must stay unmodified until lazyd confirms it has them.
    answer(&mut sock)?;
    println!("snapshot {name}: sent {} MiB in {:.2?}", len >> 20, start.elapsed());
    Ok(())
}

fn restore(socket: &Path, name: &str) -> Result<()> {
    let start = Instant::now();
    let mut sock = connect(socket)?;
    send_fd(&sock, &request(OP_RESTORE, name, 0), None)?;
    let len = answer(&mut sock)? as usize;
    let region = map_anon(len)?;

    let uffd = unsafe {
        let mut fd = libc::syscall(libc::SYS_userfaultfd, libc::O_CLOEXEC);
        if fd < 0 {
            // Without privilege only faults from user mode can be handled,
            // which is all this program generates.
            fd = libc::syscall(libc::SYS_userfaultfd, libc::O_CLOEXEC | UFFD_USER_MODE_ONLY);
        }
        if fd < 0 {
            return Err(io::Error::last_os_error()).context("userfaultfd");
        }
        OwnedFd::from_raw_fd(fd as i32)
    };
    let mut api = UffdioApi { api: UFFD_API, features: 0, ioctls: 0 };
    if unsafe { libc::ioctl(uffd.as_raw_fd(), UFFDIO_API, &mut api) } < 0 {
        return Err(io::Error::last_os_error()).context("UFFDIO_API");
    }
    let mut reg = UffdioRegister {
        start: region as u64,
        len: len as u64,
        mode: UFFDIO_REGISTER_MODE_MISSING,
        ioctls: 0,
    };
    if unsafe { libc::ioctl(uffd.as_raw_fd(), UFFDIO_REGISTER, &mut reg) } < 0 {
        return Err(io::Error::last_os_error()).context("UFFDIO_REGISTER");
    }
    send_fd(&sock, &(region as u64).to_ne_bytes(), Some(uffd.as_fd()))?;
    answer(&mut sock)?;
    println!("restore {name}: {} MiB usable after {:.2?}", len >> 20, start.elapsed());

    // Touch pages in a scattered order so each access is a separate fault.
    let pages = len / PAGE_SIZE;
    let stride = 7919 % pages.max(1) | 1;
    let stride = (stride..).find(|s| gcd(*s, pages) == 1).unwrap_or(1);
    let touch_start = Instant::now();
    let mut lat = Vec::with_capacity(pages);
    let mut wrong = 0;
    let mut page = 0;
    for _ in 0..pages {
        let t = Instant::now();
        let v = unsafe { region.add(page * PAGE_SIZE).cast::<u64>().read_volatile() };
        lat.push(t.elapsed());
        if v != page as u64 {
            wrong += 1;
        }
        page = (page + stride) % pages;
    }
    report("fault", &mut lat, touch_start.elapsed());
    if wrong > 0 {
        println!("{wrong} pages did not hold the lazybench test pattern");
    }
    Ok(())
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}
