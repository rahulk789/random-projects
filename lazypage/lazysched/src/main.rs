//! lazysched: loads the tracing programs and the sched_ext scheduler and
//! keeps them attached until interrupted. Detaching restores the kernel's
//! default scheduler.

use std::mem::MaybeUninit;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use libbpf_rs::skel::{OpenSkel, SkelBuilder};

mod bpf {
    include!(concat!(env!("OUT_DIR"), "/lazysched.skel.rs"));
}

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Print wait statistics every this many seconds (0 = never).
    #[arg(long, default_value_t = 0)]
    stats: u64,
}

/// Upper bound in microseconds of the bucket holding percentile `p`.
fn percentile(hist: &[u64], p: u64) -> u64 {
    let total: u64 = hist.iter().sum();
    let mut seen = 0;
    for (slot, n) in hist.iter().enumerate() {
        seen += n;
        if seen * 100 >= total * p {
            return 1 << slot;
        }
    }
    0
}

fn line(what: &str, hist: &[u64]) -> String {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return format!("{what}: none");
    }
    format!("{what}: {total}, p50 <{}us, p99 <{}us", percentile(hist, 50), percentile(hist, 99))
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let mut object = MaybeUninit::uninit();
    let open = bpf::LazyschedSkelBuilder::default()
        .open(&mut object)
        .context("opening BPF object")?;
    let mut skel = open.load().context("loading BPF object (are you root?)")?;

    let _tracers = [
        skel.progs.fault_begin.attach().context("attaching to handle_userfault")?,
        skel.progs.fault_end.attach().context("attaching to handle_userfault")?,
        skel.progs.fuse_begin.attach().context("attaching to fuse_request_send")?,
        skel.progs.fuse_end.attach().context("attaching to fuse_request_end")?,
    ];
    let _sched = skel
        .maps
        .lazysched_ops
        .attach_struct_ops()
        .context("attaching sched_ext scheduler")?;

    println!(
        "lazysched attached; server map pinned at {}",
        lazypage_common::SERVERS_MAP_PIN
    );

    let (tx, rx) = mpsc::channel();
    ctrlc::set_handler(move || {
        let _ = tx.send(());
    })?;

    let tick = if cli.stats > 0 { Duration::from_secs(cli.stats) } else { Duration::MAX };
    while let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(tick) {
        let bss = skel.maps.bss_data.as_ref().context("BPF globals not mapped")?;
        println!(
            "waiting now: {}  boosts: {}  {}  {}",
            bss.nr_waiters,
            bss.nr_boosts,
            line("faults", &bss.hist_fault),
            line("fuse", &bss.hist_fuse),
        );
    }
    Ok(())
}
