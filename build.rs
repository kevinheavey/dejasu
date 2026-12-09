use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=dejasu-driver.rs");
    println!("cargo:rerun-if-changed=dejasu_flow.rs");
    println!("cargo:rerun-if-env-changed=RUSTC");
    let host = env::var("HOST").expect("Cargo sets HOST");
    let target = env::var("TARGET").expect("Cargo sets TARGET");
    assert_eq!(
        host, target,
        "build Dejasu on the host where its compiler wrapper will run"
    );

    let rustc = env::var_os("RUSTC").expect("Cargo sets RUSTC");
    let sysroot = Command::new(&rustc)
        .args(["--print", "sysroot"])
        .output()
        .expect("discover the rustc sysroot");
    assert!(sysroot.status.success(), "rustc --print sysroot failed");
    let sysroot = String::from_utf8(sysroot.stdout).expect("rustc prints a UTF-8 sysroot");
    let sysroot = Path::new(sysroot.trim());
    let driver = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"))
        .join(format!("driver{}", env::consts::EXE_SUFFIX));

    // The wrapper needs rustc_private. The CLI and audited projects use
    // their ordinary compiler feature gates.
    let status = Command::new(&rustc)
        .env("RUSTC_BOOTSTRAP", "1")
        .args(["--edition=2024", "-Dwarnings", "dejasu-driver.rs", "-L"])
        .arg(format!("native={}", sysroot.join("lib").display()))
        .arg("-o")
        .arg(&driver)
        .status()
        .expect("compile the Dejasu compiler wrapper");
    assert!(
        status.success(),
        "compile the wrapper with the toolchain and rustc-dev in rust-toolchain.toml"
    );

    let version = Command::new(&rustc)
        .arg("--version")
        .output()
        .expect("read the rustc version");
    assert!(version.status.success(), "rustc --version failed");
    let version = String::from_utf8(version.stdout).expect("rustc prints a UTF-8 version");
    println!("cargo:rustc-env=DEJASU_DRIVER={}", driver.display());
    println!("cargo:rustc-env=DEJASU_SYSROOT={}", sysroot.display());
    println!("cargo:rustc-env=DEJASU_HOST={host}");
    println!("cargo:rustc-env=DEJASU_RUSTC_VERSION={}", version.trim());
}
