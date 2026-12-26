//! Bakes the deployed identity into the binary so `/api/v1/version` can be
//! compared with the commit a deployment intended to ship (Gateway #1195).
//!
//! Every value falls back to `unknown` when neither the environment nor git is
//! available, so a source tarball or a build without `.git` still compiles.

use std::path::Path;
use std::process::Command;

fn capture(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn env_or(key: &str, fallback: impl FnOnce() -> Option<String>) -> Option<String> {
    std::env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(fallback)
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // A new commit or checkout should refresh the baked identity. Worktrees have
    // no HEAD file here, in which case the hint simply never fires.
    if Path::new("../../.git/HEAD").exists() {
        println!("cargo:rerun-if-changed=../../.git/HEAD");
    }

    if let Some(commit) = env_or("CONXIAN_GIT_COMMIT", || {
        capture("git", &["rev-parse", "HEAD"])
    }) {
        println!("cargo:rustc-env=CONXIAN_GIT_COMMIT={commit}");
    }

    // Untracked files are build output, not a modified tree.
    let dirty = capture("git", &["status", "--porcelain", "-uno"])
        .map(|status| !status.is_empty())
        .unwrap_or(false);
    println!("cargo:rustc-env=CONXIAN_GIT_DIRTY={dirty}");

    if let Some(built_at) = env_or("CONXIAN_BUILT_AT", || {
        capture("date", &["-u", "+%Y-%m-%dT%H:%M:%SZ"])
    }) {
        println!("cargo:rustc-env=CONXIAN_BUILT_AT={built_at}");
    }
}
