use std::{collections::HashMap, mem};

use super::{Collection, Value, WrongType};

/// Most fields a hash keeps in its small form. Real Redis: `hash-max-listpack-entries 512`.
const MAX_SMALL_LEN: usize = 512;
/// Longest field or value, in bytes, a hash keeps in its small form.
/// Real Redis: `hash-max-listpack-value 64`.
const MAX_SMALL_BYTES: usize = 64;

/// A Redis hash: fields, each with a value.
///
/// Kept in one of two forms, as in real Redis. The form is private, so commands never know
/// which one they are working on.
#[derive(Debug, PartialEq)]
pub(crate) struct Hash(Form);

#[derive(Debug, PartialEq)]
enum Form {
    /// Fields in the order they were added. Finding one compares every field, which is
    /// cheap while there are few and short. This order is what HGETALL shows, so a small
    /// hash comes out exactly as real Redis gives it.
    Small(Vec<(Vec<u8>, Vec<u8>)>),
    /// Any number of fields, found by hashing. Its order is arbitrary, as in real Redis,
    /// where it differs between two runs of the same server.
    Large(HashMap<Vec<u8>, Vec<u8>>),
}

impl Default for Hash {
    fn default() -> Self {
        Self(Form::Small(Vec::new()))
    }
}

impl Hash {
    /// Sets `field` to `value`. Returns whether the field is new. A field already there keeps
    /// its place in the order.
    ///
    /// Once a field or value is too long, or there are too many fields, the hash moves to
    /// its large form for good, even if it shrinks later. Real Redis does not move it back.
    pub(crate) fn set(&mut self, field: Vec<u8>, value: Vec<u8>) -> bool {
        match &mut self.0 {
            Form::Small(pairs) => {
                // Length first: a long value moves the hash even for a field already there.
                if field.len() <= MAX_SMALL_BYTES && value.len() <= MAX_SMALL_BYTES {
                    if let Some((_, old)) = pairs.iter_mut().find(|(f, _)| *f == field) {
                        *old = value;
                        return false;
                    }
                    if pairs.len() < MAX_SMALL_LEN {
                        pairs.push((field, value));
                        return true;
                    }
                }
                // `take` leaves an empty Vec behind, so the pairs move into the map without
                // a copy. `self.0` is replaced right after, so that empty Vec is never seen.
                let mut map: HashMap<_, _> = mem::take(pairs).into_iter().collect();
                let added = map.insert(field, value).is_none();
                self.0 = Form::Large(map);
                added
            }
            Form::Large(map) => map.insert(field, value).is_none(),
        }
    }

    /// A copy of the value of `field`, like every method that hands values out of a value
    /// type (see `Str`). `None` if the hash has no such field.
    pub(crate) fn get(&self, field: &[u8]) -> Option<Vec<u8>> {
        match &self.0 {
            Form::Small(pairs) => pairs
                .iter()
                .find(|(f, _)| f == field)
                .map(|(_, v)| v.clone()),
            Form::Large(map) => map.get(field).cloned(),
        }
    }

    /// Returns whether the field was there.
    pub(crate) fn remove(&mut self, field: &[u8]) -> bool {
        match &mut self.0 {
            Form::Small(pairs) => {
                let Some(index) = pairs.iter().position(|(f, _)| f == field) else {
                    return false;
                };
                // `remove`, not `swap_remove`: the fields after it keep their order.
                pairs.remove(index);
                true
            }
            Form::Large(map) => map.remove(field).is_some(),
        }
    }

    /// Copies of every field and its value, in the order HGETALL gives them.
    pub(crate) fn to_pairs(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        match &self.0 {
            Form::Small(pairs) => pairs.clone(),
            Form::Large(map) => map
                .iter()
                .map(|(field, value)| (field.clone(), value.clone()))
                .collect(),
        }
    }
}

impl Collection for Hash {
    fn is_empty(&self) -> bool {
        match &self.0 {
            Form::Small(pairs) => pairs.is_empty(),
            Form::Large(map) => map.is_empty(),
        }
    }

    fn from_value_mut(value: &mut Value) -> Result<&mut Self, WrongType> {
        value.as_hash_mut()
    }

    fn into_value(self) -> Value {
        Value::Hash(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(hash: &Hash) -> Vec<(&str, &str)> {
        let Form::Small(pairs) = &hash.0 else {
            panic!("the hash is in its large form");
        };
        pairs
            .iter()
            .map(|(f, v)| {
                (
                    std::str::from_utf8(f).unwrap(),
                    std::str::from_utf8(v).unwrap(),
                )
            })
            .collect()
    }

    fn set(hash: &mut Hash, field: &str, value: &str) -> bool {
        hash.set(field.into(), value.into())
    }

    #[test]
    fn small_hash_keeps_the_order_fields_were_added_in() {
        let mut hash = Hash::default();
        assert!(set(&mut hash, "b", "1"));
        assert!(set(&mut hash, "a", "2"));
        assert!(set(&mut hash, "c", "3"));
        // A field already there keeps its place.
        assert!(!set(&mut hash, "a", "9"));
        assert_eq!(pairs(&hash), [("b", "1"), ("a", "9"), ("c", "3")]);
        // Removed and added again: it goes to the end, and the others keep their order.
        assert!(hash.remove(b"b"));
        assert!(!hash.remove(b"b"));
        assert!(set(&mut hash, "b", "5"));
        assert_eq!(pairs(&hash), [("a", "9"), ("c", "3"), ("b", "5")]);
        assert_eq!(
            hash.to_pairs(),
            hash_pairs(&[("a", "9"), ("c", "3"), ("b", "5")])
        );
    }

    fn hash_pairs(pairs: &[(&str, &str)]) -> Vec<(Vec<u8>, Vec<u8>)> {
        pairs
            .iter()
            .map(|(f, v)| (f.as_bytes().to_vec(), v.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn get_finds_a_field_in_either_form() {
        let mut hash = Hash::default();
        set(&mut hash, "f", "v");
        assert_eq!(hash.get(b"f"), Some(b"v".to_vec()));
        assert_eq!(hash.get(b"g"), None);
        set(&mut hash, "long", &"x".repeat(MAX_SMALL_BYTES + 1));
        assert!(matches!(hash.0, Form::Large(_)));
        assert_eq!(hash.get(b"f"), Some(b"v".to_vec()));
        assert_eq!(hash.get(b"g"), None);
    }

    #[test]
    fn too_many_fields_move_the_hash_to_its_large_form_for_good() {
        let mut hash = Hash::default();
        for i in 0..MAX_SMALL_LEN {
            assert!(set(&mut hash, &i.to_string(), "v"));
        }
        assert!(matches!(hash.0, Form::Small(_)));
        assert!(set(&mut hash, "one more", "v"));
        assert!(matches!(hash.0, Form::Large(_)));
        // Every field came along, and the one being set was added.
        assert_eq!(hash.to_pairs().len(), MAX_SMALL_LEN + 1);
        assert_eq!(hash.get(b"0"), Some(b"v".to_vec()));
        assert_eq!(hash.get(b"one more"), Some(b"v".to_vec()));
        // Shrinking does not move it back.
        assert!(hash.remove(b"one more"));
        assert!(hash.remove(b"0"));
        assert!(matches!(hash.0, Form::Large(_)));
    }

    #[test]
    fn a_long_field_or_value_moves_the_hash_to_its_large_form() {
        let at_limit = "x".repeat(MAX_SMALL_BYTES);
        let over_limit = "x".repeat(MAX_SMALL_BYTES + 1);

        let mut hash = Hash::default();
        set(&mut hash, &at_limit, &at_limit);
        assert!(matches!(hash.0, Form::Small(_)));
        // Changing a field already there to a long value moves it too.
        assert!(!set(&mut hash, &at_limit, &over_limit));
        assert!(matches!(hash.0, Form::Large(_)));

        let mut hash = Hash::default();
        set(&mut hash, &over_limit, "v");
        assert!(matches!(hash.0, Form::Large(_)));
        assert_eq!(hash.get(over_limit.as_bytes()), Some(b"v".to_vec()));
    }

    #[test]
    fn hash_is_empty_once_its_last_field_is_removed() {
        let mut hash = Hash::default();
        assert!(hash.is_empty());
        set(&mut hash, "f", "v");
        assert!(!hash.is_empty());
        hash.remove(b"f");
        assert!(hash.is_empty());

        let mut large = Hash::default();
        set(&mut large, &"x".repeat(MAX_SMALL_BYTES + 1), "v");
        assert!(!large.is_empty());
        large.remove("x".repeat(MAX_SMALL_BYTES + 1).as_bytes());
        assert!(large.is_empty());
    }
}
