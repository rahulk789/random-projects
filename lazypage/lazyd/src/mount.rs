//! Mounts the filesystem with the new mount API: fsopen, fsconfig, fsmount,
//! move_mount. No fusermount helper.

use std::ffi::CString;
use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use anyhow::{Context, Result};

const FSOPEN_CLOEXEC: libc::c_uint = 1;
const FSCONFIG_SET_FLAG: libc::c_uint = 0;
const FSCONFIG_SET_STRING: libc::c_uint = 1;
const FSCONFIG_CMD_CREATE: libc::c_uint = 6;
const FSMOUNT_CLOEXEC: libc::c_uint = 1;
const MOUNT_ATTR_RDONLY: libc::c_uint = 0x1;
const MOUNT_ATTR_NOSUID: libc::c_uint = 0x2;
const MOUNT_ATTR_NODEV: libc::c_uint = 0x4;
const MOVE_MOUNT_F_EMPTY_PATH: libc::c_uint = 0x4;

fn check(ret: libc::c_long) -> io::Result<RawFd> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret as RawFd)
    }
}

fn fsconfig(fs: &OwnedFd, cmd: libc::c_uint, key: &str, value: Option<&str>) -> Result<()> {
    let k = CString::new(key)?;
    let v = value.map(CString::new).transpose()?;
    let kp = if key.is_empty() { ptr::null() } else { k.as_ptr() };
    let vp = v.as_ref().map_or(ptr::null(), |v| v.as_ptr());
    check(unsafe { libc::syscall(libc::SYS_fsconfig, fs.as_raw_fd(), cmd, kp, vp, 0) })
        .with_context(|| format!("fsconfig {key}"))?;
    Ok(())
}

/// Mounts at `mountpoint` and returns the /dev/fuse connection.
pub fn mount(mountpoint: &Path) -> Result<OwnedFd> {
    let dev = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/fuse")
        .context("opening /dev/fuse")?;

    let fstype = CString::new("fuse")?;
    let fs = check(unsafe { libc::syscall(libc::SYS_fsopen, fstype.as_ptr(), FSOPEN_CLOEXEC) })
        .context("fsopen")?;
    let fs = unsafe { OwnedFd::from_raw_fd(fs) };

    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    fsconfig(&fs, FSCONFIG_SET_STRING, "source", Some("lazypage"))?;
    fsconfig(&fs, FSCONFIG_SET_STRING, "fd", Some(&dev.as_raw_fd().to_string()))?;
    fsconfig(&fs, FSCONFIG_SET_STRING, "rootmode", Some("40000"))?;
    fsconfig(&fs, FSCONFIG_SET_STRING, "user_id", Some(&uid.to_string()))?;
    fsconfig(&fs, FSCONFIG_SET_STRING, "group_id", Some(&gid.to_string()))?;
    fsconfig(&fs, FSCONFIG_SET_FLAG, "default_permissions", None)?;
    fsconfig(&fs, FSCONFIG_SET_FLAG, "allow_other", None)?;
    fsconfig(&fs, FSCONFIG_CMD_CREATE, "", None)?;

    let attrs = MOUNT_ATTR_RDONLY | MOUNT_ATTR_NOSUID | MOUNT_ATTR_NODEV;
    let mnt = check(unsafe { libc::syscall(libc::SYS_fsmount, fs.as_raw_fd(), FSMOUNT_CLOEXEC, attrs) })
        .context("fsmount")?;
    let mnt = unsafe { OwnedFd::from_raw_fd(mnt) };

    let empty = CString::new("")?;
    let target = CString::new(mountpoint.as_os_str().as_bytes())?;
    check(unsafe {
        libc::syscall(
            libc::SYS_move_mount,
            mnt.as_raw_fd(),
            empty.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            MOVE_MOUNT_F_EMPTY_PATH,
        )
    })
    .with_context(|| format!("move_mount to {}", mountpoint.display()))?;

    Ok(dev.into())
}

pub fn unmount(mountpoint: &Path) -> Result<()> {
    let target = CString::new(mountpoint.as_os_str().as_bytes())?;
    if unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) } < 0 {
        return Err(io::Error::last_os_error()).context("umount2");
    }
    Ok(())
}
