//! The check that production code never depends on the playground
//! (plan, section 3.2).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use cargo_metadata::{DependencyKind, MetadataCommand, Node, PackageId};
use eyre::{Result, WrapErr, bail};

/// The playground's package name.
pub const PACKAGE: &str = "tss-playground";

/// Fails if any package under `crates/` depends on the playground, directly
/// or through other packages. A package's own dev and build dependencies
/// count; the dev dependencies of the packages it uses don't, because Cargo
/// doesn't build those for it.
pub fn check(manifest: &Path) -> Result<()> {
    let metadata = MetadataCommand::new()
        .manifest_path(manifest)
        .exec()
        .wrap_err("running cargo metadata")?;
    let crates_dir = metadata.workspace_root.join("crates");
    let resolve = metadata
        .resolve
        .as_ref()
        .ok_or_else(|| eyre::eyre!("cargo metadata gave no dependency graph"))?;
    let nodes: HashMap<&PackageId, &Node> = resolve.nodes.iter().map(|n| (&n.id, n)).collect();
    let playground = metadata
        .packages
        .iter()
        .find(|p| p.name.as_str() == PACKAGE)
        .map(|p| &p.id)
        .ok_or_else(|| eyre::eyre!("no package named {PACKAGE}"))?;
    let offenders: Vec<&str> = metadata
        .packages
        .iter()
        .filter(|p| p.manifest_path.starts_with(&crates_dir))
        .filter(|p| reaches(&p.id, playground, &nodes))
        .map(|p| p.name.as_str())
        .collect();
    if !offenders.is_empty() {
        bail!(
            "production crates depend on {PACKAGE}: {}. Nothing under crates/ may use the playground.",
            offenders.join(", ")
        );
    }
    Ok(())
}

/// True when `target` is among the packages Cargo builds for `from`: its
/// own dependencies of any kind, then theirs, leaving out dev dependencies.
fn reaches(from: &PackageId, target: &PackageId, nodes: &HashMap<&PackageId, &Node>) -> bool {
    let deps = |id: &PackageId, dev: bool| -> Vec<&PackageId> {
        nodes.get(id).map_or_else(Vec::new, |n| {
            n.deps
                .iter()
                .filter(|d| dev || d.dep_kinds.iter().any(|k| k.kind != DependencyKind::Development))
                .map(|d| &d.pkg)
                .collect()
        })
    };
    let mut seen: HashSet<&PackageId> = HashSet::new();
    let mut stack = deps(from, true);
    while let Some(id) = stack.pop() {
        if id == target {
            return true;
        }
        if seen.insert(id) {
            stack.extend(deps(id, false));
        }
    }
    false
}
