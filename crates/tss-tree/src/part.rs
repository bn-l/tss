//! A part of an array a clone may share (PLAN_responsive-interface.md,
//! section 2.1): the array's own, written in place, until [`Part::share`]
//! puts it behind a pointer the clone holds too; then copied on its first
//! write, if the clone still holds it, and the array's own again. So writes
//! cost nothing extra while nothing is shared, and a clone costs a pointer a
//! part.

use std::sync::Arc;

#[derive(Debug)]
pub(crate) enum Part<T> {
    Own(T),
    Shared(Arc<T>),
}

impl<T: Clone + Default> Part<T> {
    #[inline]
    pub fn get(&self) -> &T {
        match self {
            Part::Own(v) => v,
            Part::Shared(v) => v,
        }
    }

    /// The part, to write to: copied first if a clone still shares it.
    #[inline]
    pub fn get_mut(&mut self) -> &mut T {
        if let Part::Shared(_) = self {
            self.take_back();
        }
        match self {
            Part::Own(v) => v,
            Part::Shared(_) => unreachable!("made the array's own above"),
        }
    }

    /// Makes a shared part this array's own: copied, if a clone still
    /// holds it. Rare, so kept out of the way of every write.
    #[cold]
    #[inline(never)]
    fn take_back(&mut self) {
        if let Part::Shared(shared) = self {
            let shared = std::mem::take(shared);
            *self = Part::Own(Arc::unwrap_or_clone(shared));
        }
    }

    /// The part for a clone, shared with this one.
    pub fn share(&mut self) -> Part<T> {
        if let Part::Own(v) = self {
            *self = Part::Shared(Arc::new(std::mem::take(v)));
        }
        match self {
            Part::Shared(v) => Part::Shared(Arc::clone(v)),
            Part::Own(_) => unreachable!("shared above"),
        }
    }
}

impl<T: Default> Default for Part<T> {
    fn default() -> Part<T> {
        Part::Own(T::default())
    }
}

impl<T: Clone> Clone for Part<T> {
    /// A copy of the part: an owned one copied, a shared one shared.
    fn clone(&self) -> Part<T> {
        match self {
            Part::Own(v) => Part::Own(v.clone()),
            Part::Shared(v) => Part::Shared(Arc::clone(v)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_part_is_copied_on_its_first_write_only_while_the_other_holds_it() {
        // Arrange
        let mut part = Part::Own(vec![1, 2, 3]);
        let mut clone = part.share();

        // Act: the original writes while the clone holds it; then the clone
        // writes, the only one left holding its copy.
        part.get_mut()[0] = 10;
        let before = clone.get().as_ptr();
        clone.get_mut()[1] = 20;

        // Assert
        assert_eq!(part.get(), &[10, 2, 3]);
        assert_eq!(clone.get(), &[1, 20, 3]);
        assert_eq!(
            clone.get().as_ptr(),
            before,
            "the clone's was its alone: taken back, not copied"
        );
        assert!(matches!((&part, &clone), (Part::Own(_), Part::Own(_))));
    }
}
