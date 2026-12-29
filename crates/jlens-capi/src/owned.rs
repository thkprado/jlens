//! JSON values dropped without recursion on every way out of the function that reads one from
//! text, or makes one to reply with.

use jlens_core::stack::with_headroom;
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use serde_json::{Error, Value};

/// What reading or making a value takes of the stack: `serde_json` does it by recursion, 127
/// levels at most of JSON text ([`Owned::read`]), each less than 1 KiB in a release build and 2.5
/// in a debug one.
const ROOM: usize = 512 << 10;

/// A JSON value, dropped by [`jlens_core::drop_json`]: `serde_json` drops one by recursion, a few
/// frames per level (0.40 #57).
pub struct Owned(pub Value);

impl Drop for Owned {
    fn drop(&mut self) {
        jlens_core::drop_json(self.0.take());
    }
}

impl Owned {
    /// The value of the JSON text `bytes`, read on a stack with room for it: a host calls from a
    /// thread of its own, as small as it made it.
    pub fn read(bytes: &[u8]) -> Result<Owned, Error> {
        with_headroom(ROOM, || serde_json::from_slice(bytes).map(Owned)).unwrap_or_else(short)
    }

    /// The value of the JSON text `bytes` of a schema's document, nested up to 1,000 levels: a
    /// schema written from samples nests two for each level of their fields, past what
    /// [`Owned::read`] takes. [`Owned::to`] has no room for one so deep.
    pub fn document(bytes: &[u8]) -> Result<Owned, Error> {
        let text = std::str::from_utf8(bytes).map_err(Error::custom)?;
        jlens_core::parse_json(text).map(Owned)
    }

    /// The JSON form of `value`, a few levels deep or as deep as the values a schema keeps (64
    /// levels), as `serde_json::to_value` makes it.
    pub fn of<T: Serialize>(value: &T) -> Owned {
        let made = with_headroom(ROOM, || serde_json::to_value(value).unwrap_or_default());
        Owned(made.unwrap_or_default())
    }

    /// A `T` read from the value, which stays: `serde_json::from_value` would drop by recursion
    /// what it does not take.
    pub fn to<T: for<'de> Deserialize<'de>>(&self) -> Result<T, Error> {
        with_headroom(ROOM, || T::deserialize(&self.0)).unwrap_or_else(short)
    }
}

/// The error of a stack with no room, which only WebAssembly has.
fn short<T>() -> Result<T, Error> {
    Err(Error::custom("the stack has no room to read it"))
}
