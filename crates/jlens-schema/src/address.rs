//! What is kept of each of many things by where it is in memory: what was read of a definition is asked
//! for again at each place that refers to it.

use std::collections::HashMap;

/// A map from where something is in memory, or a hash of that, to what is kept of it. It is kept in a
/// list, and one kind of map tells where: the code of a map for each kind of what is kept makes the
/// WebAssembly package half a KiB larger, compressed.
pub(crate) struct ByAddress<T> {
    places: HashMap<usize, usize>,
    kept: Vec<T>,
}

impl<T> Default for ByAddress<T> {
    fn default() -> Self {
        ByAddress {
            places: HashMap::new(),
            kept: Vec::new(),
        }
    }
}

impl<T> ByAddress<T> {
    /// What is kept of what is at `address`.
    pub fn get(&self, address: usize) -> Option<&T> {
        let at = self.places.get(&address)?;
        Some(&self.kept[*at])
    }

    /// What is kept of what is at `address`, made by `new` where nothing is.
    pub fn or_insert_with(&mut self, address: usize, new: impl FnOnce() -> T) -> &mut T {
        let next = self.kept.len();
        let at = *self.places.entry(address).or_insert(next);
        if at == next {
            self.kept.push(new());
        }
        &mut self.kept[at]
    }
}
