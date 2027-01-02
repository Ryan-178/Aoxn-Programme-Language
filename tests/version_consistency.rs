//! Version consistency across the package manifest, self-hosted CLI, and
//! user-facing documents. Cargo.toml is the single source of truth; this test
//! fails when a manual bump misses a copy.

use std::{fs, path::PathBuf};

fn read(root: &PathBuf, rel: &str) -> String {
    // Normalize CRLF so the newline-sensitive assertions also hold on the
    // Windows checkout (git autocrlf).
    fs::read_to_string(root.join(rel))
        .unwrap_or_else(|e| panic!("read {rel}: {e}"))
        .replace("\r\n", "\n")
}

#[test]
fn version_is_consistent_everywhere() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let version = env!("CARGO_PKG_VERSION");

    // Root manifest + package-manager crate + lockfile.
    let manifest = read(&root, "Cargo.toml");
    assert!(manifest.contains(&format!("version = \"{version}\"")), "Cargo.toml version != {version}");
    let pkg = read(&root, "crates/aoxn-pkg/Cargo.toml");
    assert!(pkg.contains(&format!("version = \"{version}\"")), "crates/aoxn-pkg/Cargo.toml version != {version}");
    let lock = read(&root, "Cargo.lock");
    for name in ["aoxn", "aoxn-pkg"] {
        let block = format!("name = \"{name}\"\nversion = \"{version}\"");
        assert!(lock.contains(&block), "Cargo.lock package {name} version != {version}");
    }

    // Self-hosted CLI literal.
    let cli = read(&root, "selfhost/cli.ax");
    let expected_fn = format!("def cli_version() -> string:\n    return \"{version}\"");
    assert!(cli.contains(&expected_fn), "selfhost/cli.ax cli_version() != {version}");

    // User-facing documents must name the current compiler version.
    let readme = read(&root, "README.md");
    assert!(readme.contains(&format!("Compiler {version}")), "README.md English header version != {version}");
    assert!(readme.contains(&format!("编译器 {version}")), "README.md Chinese header version != {version}");
    let security = read(&root, "SECURITY.md");
    assert!(security.contains(&format!("Compiler {version}")), "SECURITY.md English scope version != {version}");
    assert!(security.contains(&format!("编译器 {version}")), "SECURITY.md Chinese scope version != {version}");
    let spec = read(&root, "docs/spec.md");
    assert!(spec.contains(&format!("(v{version})")), "docs/spec.md title version != {version}");
    let agents = read(&root, "AGENTS.md");
    assert!(agents.contains(&format!("compiler version {version}")), "AGENTS.md current state version != {version}");
}
