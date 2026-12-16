//! lazyd: serves files (FUSE over io_uring) and memory (userfaultfd)
//! lazily from one store.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod fuse;
mod mount;
mod store;
mod uffd;
mod uring;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Import a directory tree into a new store.
    Import { dir: PathBuf, store: PathBuf },
    /// Mount a store and serve file reads, page faults and snapshot requests.
    Serve {
        store: PathBuf,
        #[arg(long)]
        mount: PathBuf,
        /// Unix socket for memory snapshot and restore requests.
        #[arg(long, default_value = lazypage_common::DEFAULT_SOCKET)]
        socket: PathBuf,
        /// Serve FUSE requests over /dev/fuse only, even if io_uring is available.
        #[arg(long)]
        no_uring: bool,
    },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Import { dir, store } => store::import(&dir, &store),
        Cmd::Serve { store, mount, socket, no_uring } => {
            let store = Arc::new(store::Store::open(&store)?);
            let fuse_fd = mount::mount(&mount)?;
            println!("mounted {}", mount.display());

            let (mp, sock) = (mount.clone(), socket.clone());
            ctrlc::set_handler(move || {
                // The detach makes the /dev/fuse read fail with ENODEV, which ends serve().
                if let Err(e) = mount::unmount(&mp) {
                    eprintln!("unmount: {e:#}");
                    std::process::exit(1);
                }
                let _ = std::fs::remove_file(&sock);
            })?;

            uffd::spawn_listener(&socket, store.clone())?;
            println!("snapshot socket {}", socket.display());
            fuse::serve(fuse_fd, store, !no_uring)
        }
    }
}
