//! The store: one data blob plus a manifest of extents into it.
//!
//!   data            file contents and memory snapshots, concatenated
//!   manifest.json   inode table; inode number = index + 1, root = 1
//!   snapshots.json  snapshot name -> extent

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

const DATA: &str = "data";
const MANIFEST: &str = "manifest.json";
const SNAPSHOTS: &str = "snapshots.json";

#[derive(Serialize, Deserialize)]
pub enum Kind {
    File { offset: u64 },
    /// Sorted by name.
    Dir { entries: Vec<(String, u64)> },
    Symlink { target: String },
}

#[derive(Serialize, Deserialize)]
pub struct Inode {
    /// Full st_mode, including the file type bits.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime: i64,
    pub kind: Kind,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Extent {
    pub offset: u64,
    pub len: u64,
}

struct Snapshots {
    /// Current end of the data blob.
    end: u64,
    map: BTreeMap<String, Extent>,
}

pub struct Store {
    dir: PathBuf,
    data: File,
    inodes: Vec<Inode>,
    snapshots: Mutex<Snapshots>,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        let manifest = File::open(dir.join(MANIFEST))
            .with_context(|| format!("opening {}", dir.join(MANIFEST).display()))?;
        let inodes: Vec<Inode> = serde_json::from_reader(BufReader::new(manifest))?;
        if inodes.is_empty() {
            bail!("manifest has no root inode");
        }
        let map = match File::open(dir.join(SNAPSHOTS)) {
            Ok(f) => serde_json::from_reader(BufReader::new(f))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e.into()),
        };
        let data = OpenOptions::new().read(true).write(true).open(dir.join(DATA))?;
        let end = data.metadata()?.len();
        Ok(Store {
            dir: dir.to_owned(),
            data,
            inodes,
            snapshots: Mutex::new(Snapshots { end, map }),
        })
    }

    pub fn inode(&self, ino: u64) -> Option<&Inode> {
        self.inodes.get(ino.checked_sub(1)? as usize)
    }

    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.data.read_exact_at(buf, offset)
    }

    pub fn snapshot(&self, name: &str) -> Option<Extent> {
        self.snapshots.lock().unwrap().map.get(name).copied()
    }

    /// Splices `len` bytes from `pipe` onto the end of the blob and records
    /// them as snapshot `name`.
    pub fn add_snapshot(&self, name: &str, pipe: OwnedFd, len: u64) -> Result<()> {
        let mut snaps = self.snapshots.lock().unwrap();
        let start = snaps.end;
        let mut off = start as i64;
        while (off as u64) < start + len {
            let want = (start + len - off as u64) as usize;
            let n = unsafe {
                libc::splice(
                    pipe.as_raw_fd(),
                    ptr::null_mut(),
                    self.data.as_raw_fd(),
                    &mut off,
                    want,
                    libc::SPLICE_F_MOVE,
                )
            };
            if n < 0 {
                return Err(io::Error::last_os_error()).context("splice into store");
            }
            if n == 0 {
                bail!("pipe closed after {} of {len} bytes", off as u64 - start);
            }
        }
        snaps.end = start + len;
        snaps.map.insert(name.to_owned(), Extent { offset: start, len });

        let tmp = self.dir.join(format!("{SNAPSHOTS}.tmp"));
        serde_json::to_writer(BufWriter::new(File::create(&tmp)?), &snaps.map)?;
        fs::rename(&tmp, self.dir.join(SNAPSHOTS))?;
        Ok(())
    }
}

pub fn import(dir: &Path, store: &Path) -> Result<()> {
    if !fs::metadata(dir)?.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    fs::create_dir_all(store)?;
    let mut data = File::create(store.join(DATA))?;
    let mut inodes = Vec::new();
    let mut offset = 0;
    add(dir, &mut inodes, &mut data, &mut offset)?;
    serde_json::to_writer(BufWriter::new(File::create(store.join(MANIFEST))?), &inodes)?;
    // The blob was rewritten, so extents of earlier snapshots no longer exist.
    let _ = fs::remove_file(store.join(SNAPSHOTS));
    println!("imported {} inodes, {} bytes", inodes.len(), offset);
    Ok(())
}

/// Adds `path` and everything under it. Returns its inode number, or None
/// for things the store does not represent (devices, sockets, non-UTF-8 names).
fn add(path: &Path, inodes: &mut Vec<Inode>, data: &mut File, offset: &mut u64) -> Result<Option<u64>> {
    let meta = fs::symlink_metadata(path).with_context(|| path.display().to_string())?;
    let ft = meta.file_type();

    let kind = if ft.is_file() {
        Kind::File { offset: 0 }
    } else if ft.is_dir() {
        Kind::Dir { entries: Vec::new() }
    } else if ft.is_symlink() {
        match fs::read_link(path)?.into_os_string().into_string() {
            Ok(target) => Kind::Symlink { target },
            Err(_) => return Ok(None),
        }
    } else {
        return Ok(None);
    };

    let idx = inodes.len();
    inodes.push(Inode {
        mode: meta.mode(),
        uid: meta.uid(),
        gid: meta.gid(),
        size: 0,
        mtime: meta.mtime(),
        kind,
    });

    if ft.is_file() {
        let mut src = File::open(path).with_context(|| path.display().to_string())?;
        let n = io::copy(&mut src, data)?;
        inodes[idx].kind = Kind::File { offset: *offset };
        inodes[idx].size = n;
        *offset += n;
    } else if ft.is_dir() {
        let mut entries = Vec::new();
        for entry in fs::read_dir(path).with_context(|| path.display().to_string())? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                eprintln!("skipping non-UTF-8 name in {}", path.display());
                continue;
            };
            if let Some(ino) = add(&entry.path(), inodes, data, offset)? {
                entries.push((name, ino));
            }
        }
        entries.sort();
        inodes[idx].kind = Kind::Dir { entries };
    } else if let Kind::Symlink { target } = &inodes[idx].kind {
        inodes[idx].size = target.len() as u64;
    }
    Ok(Some(idx as u64 + 1))
}
