//! Defines the Row type which makes up lines in the grid.

use std::cmp::{max, min};
use std::ops::{Index, IndexMut, Range, RangeFrom, RangeFull, RangeTo, RangeToInclusive};
use std::sync::Arc;
use std::{ptr, slice};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::grid::GridCell;
use crate::grid::identity::Identity;
use crate::index::Column;
use crate::term::cell::ResetDiscriminant;

/// A row in the grid.
#[derive(Default, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Row<T> {
    inner: Arc<Vec<T>>,

    #[cfg_attr(feature = "serde", serde(skip))]
    identity: Identity,

    #[cfg_attr(feature = "serde", serde(skip))]
    revision: u64,

    /// Maximum number of occupied entries.
    ///
    /// This is the upper bound on the number of elements in the row, which have been modified
    /// since the last reset. All cells after this point are guaranteed to be equal.
    pub(crate) occ: usize,
}

impl<T: Clone> Clone for Row<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            occ: self.occ,
            identity: Identity::default(),
            revision: self.revision,
        }
    }
}

impl<T: PartialEq> PartialEq for Row<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<T: Default> Row<T> {
    /// Create a new terminal row.
    ///
    /// Ideally the `template` should be `Copy` in all performance sensitive scenarios.
    pub fn new(columns: usize) -> Row<T> {
        debug_assert!(columns >= 1);

        let mut inner: Vec<T> = Vec::with_capacity(columns);

        // This is a slightly optimized version of `std::vec::Vec::resize`.
        unsafe {
            let mut ptr = inner.as_mut_ptr();

            for _ in 1..columns {
                ptr::write(ptr, T::default());
                ptr = ptr.offset(1);
            }
            ptr::write(ptr, T::default());

            inner.set_len(columns);
        }

        Row {
            inner: Arc::new(inner),
            occ: 0,
            identity: Identity::default(),
            revision: 0,
        }
    }

    /// Increase the number of columns in the row.
    #[inline]
    pub fn grow(&mut self, columns: usize)
    where
        T: Clone,
    {
        self.mark_mutated();
        if self.inner.len() >= columns {
            return;
        }

        Arc::make_mut(&mut self.inner).resize_with(columns, T::default);
    }

    /// Reduce the number of columns in the row.
    ///
    /// This will return all non-empty cells that were removed.
    pub fn shrink(&mut self, columns: usize) -> Option<Vec<T>>
    where
        T: GridCell + Clone,
    {
        self.mark_mutated();
        if self.inner.len() <= columns {
            return None;
        }

        // Split off cells for a new row.
        let mut new_row = Arc::make_mut(&mut self.inner).split_off(columns);
        let index = new_row
            .iter()
            .rposition(|c| !c.is_empty())
            .map_or(0, |i| i + 1);
        new_row.truncate(index);

        self.occ = min(self.occ, columns);

        if new_row.is_empty() {
            None
        } else {
            Some(new_row)
        }
    }

    /// Reset all cells in the row to the `template` cell.
    #[inline]
    pub fn reset<D>(&mut self, template: &T)
    where
        T: ResetDiscriminant<D> + GridCell + Clone,
        D: PartialEq,
    {
        self.mark_mutated();
        self.identity = Identity::default();
        debug_assert!(!self.inner.is_empty());

        // Mark all cells as dirty if template cell changed.
        let len = self.inner.len();
        if self.inner[len - 1].discriminant() != template.discriminant() {
            self.occ = len;
        }

        // Reset every dirty cell in the row.
        // Empty recycled rows need a new identity but no detached cell storage.
        if self.occ != 0 {
            for item in &mut Arc::make_mut(&mut self.inner)[0..self.occ] {
                item.reset(template);
            }
        }

        self.occ = 0;
    }
}

#[allow(clippy::len_without_is_empty)]
impl<T> Row<T> {
    /// Identity of this live row incarnation; moves preserve it, clones and resets do not.
    #[inline]
    pub fn identity(&self) -> u64 {
        self.identity.get()
    }

    /// Alias for [`Self::identity`].
    #[inline]
    pub fn id(&self) -> u64 {
        self.identity()
    }

    /// Conservative content revision, advanced before granting any mutable access.
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub(crate) fn mark_mutated(&mut self) {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("row revision exhausted");
    }

    /// Build a read-only row sharing immutable cell storage without copying cells.
    pub fn from_shared_cells(inner: Arc<Vec<T>>) -> Self {
        let occ = inner.len();
        Self {
            inner,
            occ,
            identity: Identity::default(),
            revision: 0,
        }
    }

    #[inline]
    pub fn from_vec(vec: Vec<T>, occ: usize) -> Row<T> {
        Row {
            inner: Arc::new(vec),
            occ,
            identity: Identity::default(),
            revision: 0,
        }
    }

    /// Share the cell storage without copying cells.
    ///
    /// Subsequent row mutations detach this storage before granting mutable cell access.
    /// Capture this handle, identity, and revision under the same terminal guard. For types
    /// with interior mutability, snapshot immutability also requires `T::clone` to isolate
    /// mutable state; the terminal's `Cell` satisfies this contract.
    #[inline]
    pub fn shared_cells(&self) -> Arc<Vec<T>> {
        Arc::clone(&self.inner)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    #[inline]
    pub fn last(&self) -> Option<&T> {
        self.inner.last()
    }

    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut T>
    where
        T: Clone,
    {
        self.mark_mutated();
        self.occ = self.inner.len();
        Arc::make_mut(&mut self.inner).last_mut()
    }

    #[inline]
    pub fn append(&mut self, vec: &mut Vec<T>)
    where
        T: GridCell + Clone,
    {
        self.mark_mutated();
        self.occ += vec.len();
        if !vec.is_empty() {
            Arc::make_mut(&mut self.inner).append(vec);
        }
    }

    #[inline]
    pub fn append_front(&mut self, vec: Vec<T>)
    where
        T: Clone,
    {
        self.mark_mutated();
        self.occ += vec.len();
        if !vec.is_empty() {
            Arc::make_mut(&mut self.inner).splice(..0, vec);
        }
    }

    /// Check if all cells in the row are empty.
    #[inline]
    pub fn is_clear(&self) -> bool
    where
        T: GridCell,
    {
        self.inner.iter().all(GridCell::is_empty)
    }

    #[inline]
    pub fn front_split_off(&mut self, at: usize) -> Vec<T>
    where
        T: Clone,
    {
        self.mark_mutated();
        self.occ = self.occ.saturating_sub(at);

        let inner = Arc::make_mut(&mut self.inner);
        let mut split = inner.split_off(at);
        std::mem::swap(&mut split, inner);
        split
    }
}

impl<'a, T> IntoIterator for &'a Row<T> {
    type IntoIter = slice::Iter<'a, T>;
    type Item = &'a T;

    #[inline]
    fn into_iter(self) -> slice::Iter<'a, T> {
        self.inner.iter()
    }
}

impl<'a, T: Clone> IntoIterator for &'a mut Row<T> {
    type IntoIter = slice::IterMut<'a, T>;
    type Item = &'a mut T;

    #[inline]
    fn into_iter(self) -> slice::IterMut<'a, T> {
        self.mark_mutated();
        self.occ = self.len();
        Arc::make_mut(&mut self.inner).iter_mut()
    }
}

impl<T> Index<Column> for Row<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Column) -> &T {
        &self.inner[index.0]
    }
}

impl<T: Clone> IndexMut<Column> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Column) -> &mut T {
        self.mark_mutated();
        self.occ = max(self.occ, *index + 1);
        &mut Arc::make_mut(&mut self.inner)[index.0]
    }
}

impl<T> Index<Range<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: Range<Column>) -> &[T] {
        &self.inner[(index.start.0)..(index.end.0)]
    }
}

impl<T: Clone> IndexMut<Range<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Range<Column>) -> &mut [T] {
        self.mark_mutated();
        self.occ = max(self.occ, *index.end);
        &mut Arc::make_mut(&mut self.inner)[(index.start.0)..(index.end.0)]
    }
}

impl<T> Index<RangeTo<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeTo<Column>) -> &[T] {
        &self.inner[..(index.end.0)]
    }
}

impl<T: Clone> IndexMut<RangeTo<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeTo<Column>) -> &mut [T] {
        self.mark_mutated();
        self.occ = max(self.occ, *index.end);
        &mut Arc::make_mut(&mut self.inner)[..(index.end.0)]
    }
}

impl<T> Index<RangeFrom<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeFrom<Column>) -> &[T] {
        &self.inner[(index.start.0)..]
    }
}

impl<T: Clone> IndexMut<RangeFrom<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeFrom<Column>) -> &mut [T] {
        self.mark_mutated();
        self.occ = self.len();
        &mut Arc::make_mut(&mut self.inner)[(index.start.0)..]
    }
}

impl<T> Index<RangeFull> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, _: RangeFull) -> &[T] {
        &self.inner[..]
    }
}

impl<T: Clone> IndexMut<RangeFull> for Row<T> {
    #[inline]
    fn index_mut(&mut self, _: RangeFull) -> &mut [T] {
        self.mark_mutated();
        self.occ = self.len();
        &mut Arc::make_mut(&mut self.inner)[..]
    }
}

impl<T> Index<RangeToInclusive<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeToInclusive<Column>) -> &[T] {
        &self.inner[..=(index.end.0)]
    }
}

impl<T: Clone> IndexMut<RangeToInclusive<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeToInclusive<Column>) -> &mut [T] {
        self.mark_mutated();
        self.occ = max(self.occ, *index.end + 1);
        &mut Arc::make_mut(&mut self.inner)[..=(index.end.0)]
    }
}
