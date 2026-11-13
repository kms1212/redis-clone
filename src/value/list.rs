use std::collections::VecDeque;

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

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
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
