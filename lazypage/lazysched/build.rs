use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::{env, fs};

use libbpf_cargo::SkeletonBuilder;

const SRC: &str = "src/bpf/lazysched.bpf.c";

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    let dump = Command::new("bpftool")
        .args(["btf", "dump", "file", "/sys/kernel/btf/vmlinux", "format", "c"])
        .output()
        .expect("bpftool not found; build inside `nix develop`");
    assert!(dump.status.success(), "bpftool btf dump failed");
    fs::write(out.join("vmlinux.h"), dump.stdout).unwrap();

    SkeletonBuilder::new()
        .source(SRC)
        .clang_args([OsString::from("-I"), out.clone().into_os_string()])
        .build_and_generate(out.join("lazysched.skel.rs"))
        .unwrap();

    println!("cargo:rerun-if-changed={SRC}");
}
