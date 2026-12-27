//! A limit on the memory documents' conversions hold, shared by every thread (roadmap 0.40 #2).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::Error;

/// A budget of the bytes that conversions of documents hold, shared by the threads that
/// convert them: [`Document::parse_within`](crate::Document::parse_within) and
/// [`Document::new_within`](crate::Document::new_within) count what a conversion allocates
/// before allocating it, and fail with `U1001` on the conversion that would pass the limit,
/// leaving nothing of it allocated or counted. The error's token is `documents`, which tells it
/// from the other limits'. The other conversions, and the evaluations, go on. A document gives
/// its bytes back when it is dropped.
///
/// It bounds what an application that converts large documents on several threads holds in
/// all, which no limit of one evaluation does: two conversions, each within the memory a
/// process has, may together pass it.
///
/// ```
/// use std::sync::Arc;
/// use jlens_core::{Document, MemoryBudget, ParseError};
///
/// let budget = Arc::new(MemoryBudget::new(4096));
/// let small = Document::parse_within(r#"{"a": [1, 2, 3]}"#, None, &budget).unwrap();
/// assert!(budget.held() > 0);
///
/// let large = format!("[{}]", vec![r#""some text""#; 1000].join(","));
/// let refused = Document::parse_within(&large, None, &budget);
/// assert!(matches!(refused, Err(ParseError::Limit(e)) if e.code() == "U1001"));
///
/// drop(small);
/// assert_eq!(budget.held(), 0);
/// ```
///
/// The bytes are those a document asks of its allocator, as
/// [`Document::memory_size`](crate::Document::memory_size) counts them, so the allocator holds
/// somewhat more: it rounds each allocation up, and keeps what is freed for its next ones.
pub struct MemoryBudget {
    limit: AtomicUsize,
    held: AtomicUsize,
}

impl MemoryBudget {
    /// A budget of `limit` bytes; `usize::MAX` sets no limit, and the budget only counts.
    pub const fn new(limit: usize) -> Self {
        MemoryBudget {
            limit: AtomicUsize::new(limit),
            held: AtomicUsize::new(0),
        }
    }

    /// The limit, in bytes; `usize::MAX` when there is none.
    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    /// Changes the limit. What is already held stays, even past a lower limit; the conversions
    /// that follow count against the new one.
    pub fn set_limit(&self, limit: usize) {
        self.limit.store(limit, Ordering::Relaxed);
    }

    /// The bytes the budget's conversions hold now, and those that conversions under way have
    /// set aside: each takes from the budget 64 KiB at a time, and gives back what it did not
    /// use when it ends.
    pub fn held(&self) -> usize {
        self.held.load(Ordering::Relaxed)
    }

    /// Counts `bytes` that the caller is about to allocate and keep, such as a document's text,
    /// against the budget: they are given back when the [`Charge`] is dropped. Fails with
    /// `U1001` when they would pass the limit, counting nothing.
    pub fn charge(self: &Arc<Self>, bytes: usize) -> Result<Charge, Error> {
        if !self.take(bytes) {
            return Err(self.refusal());
        }
        Ok(Charge {
            budget: self.clone(),
            bytes,
        })
    }

    /// Takes `bytes` from the budget, unless they would pass its limit.
    fn take(&self, bytes: usize) -> bool {
        let limit = self.limit();
        let mut held = self.held.load(Ordering::Relaxed);
        loop {
            let Some(after) = held.checked_add(bytes).filter(|&after| after <= limit) else {
                return false;
            };
            match self
                .held
                .compare_exchange_weak(held, after, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(now) => held = now,
            }
        }
    }

    fn give_back(&self, bytes: usize) {
        self.held.fetch_sub(bytes, Ordering::Relaxed);
    }

    /// The error of a conversion refused, told from the other size limits by its token: a host
    /// may make room, as by collecting the documents it dropped, and convert again.
    pub(crate) fn refusal(&self) -> Error {
        Error::new("U1001").with("token", "documents").with(
            "message",
            format!(
                "The documents' conversions would pass their memory limit of {} bytes",
                self.limit()
            ),
        )
    }
}

impl fmt::Debug for MemoryBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryBudget")
            .field("limit", &self.limit())
            .field("held", &self.held())
            .finish()
    }
}

/// Bytes counted against a [`MemoryBudget`], given back when it is dropped.
pub struct Charge {
    budget: Arc<MemoryBudget>,
    bytes: usize,
}

impl Charge {
    /// The bytes counted.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.budget.give_back(self.bytes);
    }
}

impl fmt::Debug for Charge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Charge").field(&self.bytes).finish()
    }
}

/// What a conversion under way has counted against a budget, and set aside from it.
pub(crate) struct Counting {
    budget: Arc<MemoryBudget>,
    /// The bytes counted so far.
    used: usize,
    /// The bytes taken from the budget, at least `used`.
    taken: usize,
    /// Whether a count passed the limit: the conversion fails.
    refused: bool,
}

impl Counting {
    /// What a conversion takes from its budget at a time, so that the threads converting share
    /// one atomic counter at a cost that stays out of the conversion's time.
    const STEP: usize = 64 * 1024;

    pub(crate) fn new(budget: &Arc<MemoryBudget>) -> Self {
        Counting {
            budget: budget.clone(),
            used: 0,
            taken: 0,
            refused: false,
        }
    }

    /// Counts `bytes` about to be allocated; `false` when they would pass the limit, or the
    /// count `usize`, and from then on.
    #[inline]
    pub(crate) fn count(&mut self, bytes: usize) -> bool {
        if self.refused {
            return false;
        }
        let Some(used) = self.used.checked_add(bytes) else {
            self.refused = true;
            return false;
        };
        self.used = used;
        if self.used <= self.taken {
            return true;
        }
        self.take()
    }

    #[cold]
    fn take(&mut self) -> bool {
        let short = self.used - self.taken;
        // A step when the budget has room for it, else what is short.
        for bytes in [short.max(Self::STEP), short] {
            if self.budget.take(bytes) {
                self.taken += bytes;
                return true;
            }
        }
        self.refused = true;
        false
    }

    pub(crate) fn refused(&self) -> bool {
        self.refused
    }

    /// The charge of the conversion, which gives back what it took and did not use; or the
    /// error of its refusal, having given everything back.
    pub(crate) fn finish(mut self) -> Result<Charge, Error> {
        let taken = std::mem::take(&mut self.taken);
        if self.refused {
            self.budget.give_back(taken);
            return Err(self.budget.refusal());
        }
        self.budget.give_back(taken - self.used);
        Ok(Charge {
            budget: self.budget.clone(),
            bytes: self.used,
        })
    }
}

impl Drop for Counting {
    /// A conversion that fails for another reason gives back what it took.
    fn drop(&mut self) {
        self.budget.give_back(self.taken);
    }
}

/// Why [`Document::parse_within`](crate::Document::parse_within) or
/// [`Document::parse_with`](crate::Document::parse_with) made no document.
#[derive(Debug)]
pub enum ParseError {
    /// The text is not JSON, or nests more than 1,000 levels deep.
    Json(serde_json::Error),
    /// The document would pass its budget's limit: a `U1001` error.
    Limit(Error),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Json(error) => error.fmt(f),
            ParseError::Limit(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ParseError::Json(error) => Some(error),
            ParseError::Limit(error) => Some(error),
        }
    }
}
