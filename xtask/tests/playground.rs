//! The playground check, run on small workspaces built for the purpose.

use std::fs;
use std::path::Path;

fn package(root: &Path, dir: &str, name: &str, deps: &str) {
    let path = root.join(dir);
    fs::create_dir_all(path.join("src")).expect("package folder");
    fs::write(
        path.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{deps}"),
    )
    .expect("manifest");
    fs::write(path.join("src/lib.rs"), "").expect("lib.rs");
}

/// A workspace with the playground, a production crate `core`, and `middle`,
/// whose manifest section `middle_deps` decides what it depends on.
fn workspace(middle_deps: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("temporary folder");
    fs::write(
        root.path().join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\", \"playground\"]\n",
    )
    .expect("workspace manifest");
    package(root.path(), "playground", "tss-playground", "");
    package(root.path(), "crates/middle", "middle", middle_deps);
    package(
        root.path(),
        "crates/core",
        "core",
        "[dependencies]\nmiddle = { path = \"../middle\" }\n",
    );
    root
}

#[test]
fn production_crates_that_reach_the_playground_through_another_crate_are_named() {
    // Arrange: core depends on middle, which depends on the playground.
    let ws = workspace("[dependencies]\ntss-playground = { path = \"../../playground\" }\n");

    // Act
    let err = xtask::playground::check(&ws.path().join("Cargo.toml")).expect_err("the check fails");

    // Assert
    let message = err.to_string();
    assert!(message.contains("core") && message.contains("middle"), "{message}");
}

#[test]
fn a_dev_dependency_counts_for_its_own_crate_but_not_for_the_crates_using_it() {
    // Arrange: middle needs the playground only for its tests.
    let ws = workspace("[dev-dependencies]\ntss-playground = { path = \"../../playground\" }\n");

    // Act
    let err = xtask::playground::check(&ws.path().join("Cargo.toml")).expect_err("middle is caught");

    // Assert
    let message = err.to_string();
    assert!(message.contains(": middle."), "{message}");
}

#[test]
fn a_workspace_whose_crates_leave_the_playground_alone_passes() {
    // Arrange
    let ws = workspace("");

    // Act
    let result = xtask::playground::check(&ws.path().join("Cargo.toml"));

    // Assert
    assert!(result.is_ok(), "{result:?}");
}
