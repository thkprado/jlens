//! What the shapes that a value may have say of it, for the entry of an answer that tells it.

use crate::room::{Said, Source};
use crate::shape::{JsonType, Shape, in_order};

/// What shapes say of a value: each text as the first that has it says it, and the rest as all do.
#[derive(Default)]
pub(super) struct Says<'r> {
    /// How many shapes say it.
    shapes: usize,
    types: Vec<JsonType>,
    /// One of them does not list the values, or the value may have others.
    open: bool,
    /// The fewest items of those that are arrays.
    fewest: Option<u64>,
    pub domain: Option<&'r String>,
    pub format: Option<&'r String>,
    pub label: Option<&'r String>,
    pub description: Option<&'r String>,
    pub lists: Vec<Source<'r>>,
    pub keywords: Vec<Source<'r>>,
}

impl<'r> Says<'r> {
    /// Adds what `shape` says of what the value is.
    pub fn add(&mut self, shape: &'r Shape) {
        self.shapes += 1;
        self.open |=
            shape.enumeration.is_none() || shape.enumeration_inferred || shape.domain.is_some();
        self.of_types(&shape.types);
        if shape.types.contains(&JsonType::Array) {
            self.of_items(shape.min_items.unwrap_or(0));
        }
        self.domain = self.domain.or(shape.domain.as_ref());
        self.format = self.format.or(shape.format.as_ref());
        let list = shape.enumeration.as_deref().map(Said::Values);
        self.lists.extend(list.map(Source::One));
    }

    fn of_types(&mut self, types: &[JsonType]) {
        for t in types {
            if !self.types.contains(t) {
                self.types.push(*t);
            }
        }
    }

    fn of_items(&mut self, least: u64) {
        self.fewest = Some(self.fewest.map_or(least, |fewest| fewest.min(least)));
    }

    /// Adds what `shape` says of what the value is called and of what it means.
    pub fn name(&mut self, shape: &'r Shape) {
        self.label = self.label.or(shape.label.as_ref());
        self.description = self.description.or(shape.description.as_ref());
        // Those of a shape that is written at the place, and that the value may have, are the same.
        let same = |of: &Source<'_>| match of {
            Source::One(Said::Keywords(of)) => std::ptr::eq(*of, &shape.extensions),
            _ => false,
        };
        if !shape.extensions.is_empty() && !self.keywords.iter().take(4).any(same) {
            let keywords = Said::Keywords(&shape.extensions);
            self.keywords.push(Source::One(keywords));
        }
    }

    /// Adds what `all` say of what the value is, as [`Says::add`] does.
    pub fn add_all(&mut self, all: &'r Together<'_>) {
        self.shapes += all.says.shapes;
        self.open |= all.says.open;
        self.of_types(&all.says.types);
        if let Some(least) = all.says.fewest {
            self.of_items(least);
        }
        self.domain = self.domain.or(all.says.domain);
        self.format = self.format.or(all.says.format);
        if !all.lists.is_empty() {
            self.lists.push(Source::All(&all.lists));
        }
    }

    /// Adds what `all` say of what the value is called, as [`Says::name`] does.
    pub fn name_all(&mut self, all: &'r Together<'_>) {
        self.label = self.label.or(all.says.label);
        self.description = self.description.or(all.says.description);
        if !all.keywords.is_empty() {
            self.keywords.push(Source::All(&all.keywords));
        }
    }

    /// Whether one shape alone says it, whose list is told as it is.
    pub fn is_alone(&self) -> bool {
        self.shapes == 1
    }

    /// Takes the types that the shapes give, in order where they are of several.
    pub fn take_types(&mut self) -> Vec<JsonType> {
        let mut types = std::mem::take(&mut self.types);
        if self.shapes > 1 {
            in_order(&mut types);
        }
        types
    }

    /// Whether the value is one of those listed ([`Use::closed`](super::Use::closed)).
    pub fn is_closed(&self) -> bool {
        self.shapes > 0 && !self.open
    }

    /// The fewest items that the value has, if it is an array that has any.
    pub fn min_items(&self) -> Option<u64> {
        // One that a JavaScript number and a `long` of Java hold: no array has as many.
        let least = self.fewest.map(|least| least.min(u32::MAX.into()));
        least.filter(|least| *least > 0)
    }
}

/// What all the shapes that a definition stands for say, gathered once for all the places that refer
/// to it.
pub(super) struct Together<'a> {
    /// But for `lists` and `keywords`.
    says: Says<'a>,
    lists: Vec<Said<'a>>,
    keywords: Vec<Said<'a>>,
    /// Whether completion leaves out all of them ([`Shape::hidden`]).
    pub hidden: bool,
}

impl<'a> Together<'a> {
    pub fn of(shapes: impl Iterator<Item = &'a Shape>) -> Self {
        let mut all = Together {
            says: Says::default(),
            lists: Vec::new(),
            keywords: Vec::new(),
            hidden: true,
        };
        for shape in shapes {
            all.says.add(shape);
            all.says.name(shape);
            all.hidden &= shape.hidden;
            let one = |of: Source<'a>| match of {
                Source::One(said) => Some(said),
                Source::All(_) => None,
            };
            all.lists.extend(all.says.lists.pop().and_then(one));
            all.keywords.extend(all.says.keywords.pop().and_then(one));
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A shape that is written at a place, and that the value there may have, says once what both say.
    #[test]
    fn what_a_shape_says_as_both_counts_once() {
        let mut shape = Shape::default();
        shape.extensions.insert("x-id".to_owned(), json!(17));
        let other = shape.clone();
        let mut says = Says::default();
        for shape in [&shape, &other, &shape] {
            says.name(shape);
        }
        assert_eq!(says.keywords.len(), 2);
    }
}
