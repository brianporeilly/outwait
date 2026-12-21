//! Finds the `outwait-testbin` binary for tests in other crates.
//!
//! Cargo only tells a package's own integration tests where its binaries are, so tests elsewhere
//! call [`path`]. It looks next to the running test executable (`target/<profile>/`), which is
//! where `cargo nextest run --workspace` and `just test` put a fresh build. If the binary isn't
//! there (for example `cargo test -p outwait-core` on a clean tree), it builds it once with
//! Cargo. Set `OUTWAIT_TESTBIN` to use a specific binary instead.

use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// Environment variable that overrides where the binary is.
pub const PATH_ENV: &str = "OUTWAIT_TESTBIN";

/// The path to the `outwait-testbin` binary.
///
/// # Panics
///
/// If the binary can't be found or built; this is test setup, so failing loudly is right.
#[must_use]
pub fn path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(find_or_build).clone()
}

fn find_or_build() -> PathBuf {
    if let Some(path) = env::var_os(PATH_ENV).filter(|value| !value.is_empty()) {
        return path.into();
    }
    let file_name = format!("outwait-testbin{}", env::consts::EXE_SUFFIX);
    let exe = env::current_exe().expect("the test executable has a path");
    let find = || {
        exe.ancestors()
            .skip(1)
            .map(|dir| dir.join(&file_name))
            .find(|candidate| candidate.is_file())
    };
    if let Some(found) = find() {
        return found;
    }
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .args([
            "build",
            "--package",
            "outwait-testbin",
            "--bin",
            "outwait-testbin",
        ])
        .status()
        .expect("cargo runs");
    assert!(status.success(), "building outwait-testbin failed");
    find().expect("outwait-testbin is next to the test executable after building it")
}
