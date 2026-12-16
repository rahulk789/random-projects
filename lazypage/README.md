# lazypage

Makes a large directory tree and a large memory region usable immediately, and
loads each piece only when something touches it. A second process, a custom
CPU scheduler, keeps those on-demand loads fast when the machine is busy.

It is an experiment for learning six Linux interfaces by making them work
together, not a production tool.

![lazyd and lazybench demo](docs/demo.gif)

The demo runs `lazyd` and `lazybench` in an unprivileged user namespace, so it
does not include `lazysched`. The recording is in `docs/demo.cast`; replay it
with `asciinema play docs/demo.cast`.

| Interface | Where it is used |
|---|---|
| `fsopen` / `fsmount` / `move_mount` | Mounting the filesystem without `fusermount` (`lazyd/src/mount.rs`) |
| FUSE over io_uring | Serving file requests through per-CPU rings (`lazyd/src/uring.rs`) |
| userfaultfd | Filling a client's memory pages on first touch (`lazyd/src/uffd.rs`) |
| `vmsplice` / `splice` | Sending a memory region to the store without copying it through userspace |
| eBPF tracing | Counting and timing tasks blocked on a page fault or FUSE request |
| sched_ext | Running the daemon's threads first while such tasks are waiting |

## The parts

**`lazyd`** is the data daemon. It imports a directory into a store, mounts the
store read-only, and listens on a Unix socket for memory snapshot and restore
requests. It works under any scheduler.

**`lazysched`** is the scheduler. Its tracing programs keep a count of tasks
waiting on a userfaultfd fault or a FUSE request. Its sched_ext scheduler is a
single FIFO queue that puts registered server threads at the head while that
count is above zero. It knows nothing about `lazyd` beyond a list of thread IDs.

**`lazybench`** is the client and benchmark. It reads files from the mount,
sends a memory snapshot, or restores one, and prints latency percentiles.

The two daemons share one thing: a BPF map pinned at
`/sys/fs/bpf/lazypage_servers`. `lazysched` creates it, and each `lazyd` worker
thread writes its thread ID into it.

## Requirements

- Linux 6.14 or newer with `CONFIG_SCHED_CLASS_EXT`, `CONFIG_FUSE_IO_URING`,
  `CONFIG_USERFAULTFD` and `CONFIG_DEBUG_INFO_BTF`.
- Root, for mounting, loading BPF and replacing the scheduler.
- FUSE over io_uring switched on (it is off by default):

  ```
  echo 1 | sudo tee /sys/module/fuse/parameters/enable_uring
  ```

  On NixOS, to keep it across reboots:

  ```nix
  boot.extraModprobeConfig = "options fuse enable_uring=1";
  ```

  Without it `lazyd` falls back to plain `/dev/fuse` and says so at startup.

## Building

The flake provides the toolchain (Rust, clang, bpftool, libelf, zlib):

```
nix develop
cargo build
```

`lazysched` generates `vmlinux.h` from the running kernel at build time, so
build it on the machine that will run it.

## Running

```
# One-time: turn a directory into a store.
./target/debug/lazyd import ~/some-directory /tmp/store

# Terminal 1: the scheduler. Replaces the system scheduler until Ctrl-C.
sudo ./target/debug/lazysched --stats 2

# Terminal 2: the daemon.
sudo mkdir -p /mnt/lazy
sudo ./target/debug/lazyd serve /tmp/store --mount /mnt/lazy
```

Start `lazysched` first the first time, so the server map exists when `lazyd`
registers its threads. The map stays pinned afterwards.

Then, as a client:

```
ls -l /mnt/lazy

sudo ./target/debug/lazybench files /mnt/lazy               # read every file
sudo ./target/debug/lazybench files /mnt/lazy --stat-only   # like ls -lR
sudo ./target/debug/lazybench snapshot s1 --mib 256         # store a memory region
sudo ./target/debug/lazybench restore s1                    # fault it back in
```

Add `--hogs N` to any `lazybench` command to run N threads that spin in a busy
loop for the duration. They compete with `lazyd` for CPU time, which is the
situation the scheduler is meant to help with. To measure its effect, run the
same command with `--hogs` set above your CPU count, once with `lazysched`
attached and once without, and compare the p99 figures.

Ctrl-C on `lazyd` unmounts the filesystem. Ctrl-C on `lazysched` restores the
kernel's default scheduler; the kernel also ejects it on its own if it ever
stalls a task.

## Store format

A store is a directory with three files:

| File | Contents |
|---|---|
| `data` | File contents and memory snapshots, concatenated |
| `manifest.json` | The inode table: metadata, and for each file its offset in `data` |
| `snapshots.json` | Snapshot name to offset and length in `data` |

All metadata is loaded into memory at startup, so listings and `stat` never
touch `data`. Running `import` again rewrites `data` and discards the snapshots.

## Snapshot protocol

Clients talk to `lazyd` over a Unix stream socket (`/run/lazyd.sock` by
default). The message layout is documented in `common/src/lib.rs`.

- **Snapshot:** the client passes the read end of a pipe and `vmsplice`s its
  region into the write end. `lazyd` splices the pipe onto the end of `data`.
- **Restore:** the client maps an empty region of the snapshot's size, registers
  it with a userfaultfd, and passes that descriptor to `lazyd`, which answers
  each page fault with `UFFDIO_COPY`. The client keeps the connection open for
  as long as it uses the region.

## Status

Tested, in an unprivileged user namespace on Linux 6.18: import, mounting, file
serving over io_uring and over `/dev/fuse`, snapshot, lazy restore and clean
shutdown.

Written but never run: everything in `lazysched`, which needs root.

## Limitations

- Read-only filesystem. Hard links are stored as separate files; devices,
  sockets and non-UTF-8 names are skipped on import.
- Directory listings do not include `.` and `..`.
- The store is local. There is no remote backend and no deduplication.
- Memory restore needs a cooperating client. It cannot checkpoint or restore an
  arbitrary process the way CRIU does.
- The tracing programs count every userfaultfd and FUSE wait on the system, not
  only those served by `lazyd`.
- If `lazyd` dies, clients blocked on a page fault stay blocked.
