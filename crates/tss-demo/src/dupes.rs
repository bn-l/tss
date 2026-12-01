//! A stand-in for the Duplicates tab's engine: the planted copies, "found" over
//! simulated time so the narrowing range and the groups appearing can be seen.

use tss_model::analysis::{DupeGroup, DupeProgress, DupeReport};
use tss_model::{NodeId, TreeRead};

use crate::blueprint::PlantedDupes;
use crate::live::DemoTree;

/// Seconds the simulated hashing takes once the scan has finished.
pub const HASH_SECONDS: f64 = 7.0;
/// Candidates that share a size but turn out to differ, as a share of real waste.
const FALSE_CANDIDATES: f64 = 0.45;

/// The report `elapsed` seconds after the scan finished, or while it still runs.
pub fn report(t: &DemoTree, planted: &[PlantedDupes], elapsed: Option<f64>) -> DupeReport {
    let mut groups: Vec<DupeGroup> = planted.iter().filter_map(|p| group(t, p)).collect();
    groups.sort_by(|a, b| b.reclaimable.cmp(&a.reclaimable).then(b.size.cmp(&a.size)));
    let waste: u64 = groups.iter().map(|g| g.reclaimable).sum();
    let false_waste = (waste as f64 * FALSE_CANDIDATES) as u64;
    let upper_bound = waste + false_waste;
    let bytes_total: u64 = groups.iter().map(|g| g.size * g.members.len() as u64).sum::<u64>() + 2 * false_waste;
    let candidates: u64 = groups.iter().map(|g| g.members.len() as u64).sum::<u64>() * 3;
    let Some(elapsed) = elapsed else {
        return DupeReport {
            progress: DupeProgress::WaitingForScan,
            upper_bound,
            range: (0, upper_bound),
            groups: Vec::new(),
        };
    };
    let f = (elapsed / HASH_SECONDS).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - f).powi(2);
    let found = ((groups.len() as f64) * eased).floor() as usize;
    let found = if f >= 1.0 { groups.len() } else { found };
    let confirmed: u64 = groups.iter().take(found).map(|g| g.reclaimable).sum();
    let open: u64 = groups.iter().skip(found).map(|g| g.reclaimable).sum();
    let open_false = (false_waste as f64 * (1.0 - eased)) as u64;
    groups.truncate(found);
    let bytes_read = (bytes_total as f64 * eased) as u64;
    let progress = if f >= 1.0 {
        DupeProgress::Done {
            bytes_read: bytes_total,
        }
    } else {
        DupeProgress::Hashing {
            candidates,
            bytes_total,
            bytes_read,
        }
    };
    DupeReport {
        progress,
        upper_bound,
        range: (confirmed, confirmed + open + open_false),
        groups,
    }
}

fn group(t: &DemoTree, p: &PlantedDupes) -> Option<DupeGroup> {
    let members: Vec<NodeId> = p.members.iter().copied().filter(|&m| t.is_present(m)).collect();
    if members.len() < 2 {
        return None;
    }
    let size = members.iter().map(|&m| t.disk(m)).min().unwrap_or(0);
    let original = members
        .iter()
        .enumerate()
        .min_by_key(|(_, m)| (t.path_ids(**m).len(), t.mtime(**m)))
        .map_or(0, |(i, _)| i);
    let reclaimable = if p.already_clones {
        0
    } else {
        size * (members.len() as u64 - 1)
    };
    Some(DupeGroup {
        kind: p.kind,
        members,
        size,
        reclaimable,
        already_clones: p.already_clones,
        original,
    })
}
