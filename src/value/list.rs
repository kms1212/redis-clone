use std::collections::VecDeque;

use super::{Collection, Value, WrongType};

/// Which end of a list a command works on.
#[derive(Clone, Copy)]
pub(crate) enum End {
    Left,
    Right,
}

/// A Redis list: elements in order, cheap to add at either end.
///
/// A `VecDeque` is a ring buffer, so both ends cost O(1); a `Vec` would shift every
/// element on each left push. The collection is private, so it can be swapped for another
/// without touching the commands.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct List(VecDeque<Vec<u8>>);

impl List {
    pub(crate) fn push(&mut self, end: End, element: Vec<u8>) {
        match end {
            End::Left => self.0.push_front(element),
            End::Right => self.0.push_back(element),
        }
    }

    /// `None` when the list is empty.
    pub(crate) fn pop(&mut self, end: End) -> Option<Vec<u8>> {
        match end {
            End::Left => self.0.pop_front(),
            End::Right => self.0.pop_back(),
        }
    }

    /// The elements from index `start` to index `stop`, both included, as LRANGE counts:
    /// a negative index counts from the end (-1 is the last element), and a range that
    /// reaches outside the list is cut down to the part inside it, never an error.
    ///
    /// Each element comes out as a copy, like every method that hands values out of a value
    /// type (see `Str`): the list keeps its own, in whatever form it stores them.
    pub(crate) fn range(&self, start: i64, stop: i64) -> impl Iterator<Item = Vec<u8>> {
        // Fits: a list cannot hold anywhere near i64::MAX elements.
        let len = self.0.len() as i64;
        // Cannot overflow: `len` is zero or more and `index` is negative.
        let from_start = |index: i64| if index < 0 { len + index } else { index };
        let start = from_start(start).max(0);
        let stop = from_start(stop).min(len - 1);
        let inside = if start > stop {
            // Also the case when `start` is past the end or `stop` is before the start.
            0..0
        } else {
            // Both are now between 0 and len - 1, so they fit in usize.
            start as usize..stop as usize + 1
        };
        self.0.range(inside).cloned()
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

impl Collection for List {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn from_value_mut(value: &mut Value) -> Result<&mut Self, WrongType> {
        value.as_list_mut()
    }

    fn into_value(self) -> Value {
        Value::List(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_adds_at_the_given_end() {
        let mut list = List::default();
        assert!(list.is_empty());
        list.push(End::Right, b"a".to_vec());
        list.push(End::Right, b"b".to_vec());
        list.push(End::Left, b"x".to_vec());
        assert_eq!(list.len(), 3);
        assert_eq!(list.0, [&b"x"[..], b"a", b"b"]);
    }

    #[test]
    fn range_counts_like_lrange() {
        let mut list = List::default();
        for element in [b"a", b"b", b"c", b"d", b"e"] {
            list.push(End::Right, element.to_vec());
        }
        let range = |start, stop| list.range(start, stop).collect::<Vec<_>>();
        let all = [&b"a"[..], b"b", b"c", b"d", b"e"];
        assert_eq!(range(0, -1), all);
        assert_eq!(range(0, 0), [b"a"]);
        assert_eq!(range(1, 3), [b"b", b"c", b"d"]);
        assert_eq!(range(-2, -1), [b"d", b"e"]);
        // Outside the list on either side: cut down, not an error.
        assert_eq!(range(-100, 100), all);
        assert_eq!(range(i64::MIN, i64::MAX), all);
        assert_eq!(range(3, 100), [b"d", b"e"]);
        let empty: [&[u8]; 0] = [];
        assert_eq!(range(5, 10), empty);
        assert_eq!(range(3, 1), empty);
        assert_eq!(range(-1, -2), empty);
        assert_eq!(range(-100, -6), empty);
        assert_eq!(range(i64::MAX, i64::MIN), empty);
        assert_eq!(List::default().range(0, -1).count(), 0);
    }

    #[test]
    fn pop_takes_from_the_given_end_until_the_list_is_empty() {
        let mut list = List::default();
        for element in [b"a", b"b", b"c"] {
            list.push(End::Right, element.to_vec());
        }
        assert_eq!(list.pop(End::Left), Some(b"a".to_vec()));
        assert_eq!(list.pop(End::Right), Some(b"c".to_vec()));
        assert_eq!(list.pop(End::Right), Some(b"b".to_vec()));
        assert_eq!(list.pop(End::Left), None);
        assert!(list.is_empty());
    }
}
