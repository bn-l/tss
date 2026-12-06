//! Which copy of a group is the original, the one to keep (plan, section
//! 9.6): one inside a reference folder, such as a photo library, comes
//! first; then the oldest, the shallowest and the one with the shortest
//! name, in the order the user chose which leads.

use std::path::PathBuf;

use crate::Candidate;

/// The criterion that leads, after a reference folder; the other two keep
/// their order behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum First {
    /// The oldest modification time.
    #[default]
    Oldest,
    /// The fewest folders deep.
    Shallowest,
    ShortestName,
}

impl First {
    pub const ALL: [First; 3] = [First::Oldest, First::Shallowest, First::ShortestName];

    /// The next, as `O` cycles them.
    pub fn next(self) -> First {
        let at = First::ALL.iter().position(|&f| f == self).unwrap_or(0);
        First::ALL[(at + 1) % First::ALL.len()]
    }
}

/// The place in `members` of the copy to keep. `references` are folders
/// holding originals.
pub fn original(members: &[Candidate], references: &[PathBuf], first: First) -> usize {
    let lead = First::ALL.iter().position(|&f| f == first).unwrap_or(0);
    // The criteria in order: the one that leads, then the others as listed.
    let order: Vec<usize> = std::iter::once(lead).chain((0..3).filter(|&i| i != lead)).collect();
    let rank = |c: &Candidate| {
        let all = [c.mtime, c.path.components().count() as i64, c.name.len() as i64];
        let referenced = references.iter().any(|r| c.path.starts_with(r));
        (
            !referenced,
            order.iter().map(|&i| all[i]).collect::<Vec<_>>(),
            c.path.clone(),
        )
    };
    (0..members.len()).min_by_key(|&i| rank(&members[i])).unwrap_or(0)
}
