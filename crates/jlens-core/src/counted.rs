//! What the tests count to tell that twice the expression takes the analysis of its reads
//! ([`reads`](crate::reads)) about twice the work: the nodes it meets, and the places, the scopes and
//! the calls it looks at. A count is the same on any machine, where a time is not (`cargo xtask
//! growth` shows the times).

/// What reads the forms counted here, which `cargo xtask growth` times.
#[cfg(test)]
#[path = "../../../xtask/src/growth_reads.rs"]
mod growth;

/// Counts `n` looks at an item of a list, in a test.
#[inline]
pub(crate) fn looked(n: usize) {
    #[cfg(test)]
    tests::LOOKED.with(|looked| looked.set(looked.get() + n));
    #[cfg(not(test))]
    let _ = n;
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::growth;
    use crate::{Bindings, Expression};

    thread_local! {
        pub(super) static LOOKED: Cell<usize> = const { Cell::new(0) };
    }

    /// How many looks `run` takes.
    fn looks<T>(run: impl FnOnce() -> T) -> usize {
        let before = LOOKED.get();
        run();
        LOOKED.get() - before
    }

    /// Each of the `reads` of `benches/growth.json` takes about twice the looks at twice the size, for
    /// the fields read and for the sites.
    #[test]
    fn twice_the_expression_takes_about_twice_the_looks() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../benches/growth.json");
        let mut forms = growth::forms(&std::fs::read_to_string(path).unwrap());
        forms.retain(|form| form.bounded.is_none());
        assert!(!forms.is_empty());
        let growing = |form: &growth::Form| {
            let [.., size, _] = form.sizes.as_slice() else {
                panic!("{}: two sizes", form.name);
            };
            let [once, twice] = [*size, 2 * size].map(|n| {
                let expression = Expression::compile(&form.written(n))
                    .unwrap_or_else(|e| panic!("{} at {n}: {e}", form.name));
                let sites = || expression.sites_with(&Bindings::new());
                [looks(|| expression.reads()), looks(sites)]
            });
            (once.into_iter().zip(twice))
                .any(|(once, twice)| twice > once * 9 / 4)
                .then(|| format!("{}: {once:?} looks, then {twice:?}", form.name))
        };
        // Each thread counts its own.
        let next = AtomicUsize::new(0);
        let take = || forms.get(next.fetch_add(1, Ordering::Relaxed));
        let run = || {
            std::iter::from_fn(take)
                .filter_map(growing)
                .collect::<Vec<_>>()
        };
        let growing: Vec<String> = std::thread::scope(|scope| {
            let runs = [(); 4].map(|()| scope.spawn(run));
            (runs.into_iter())
                .flat_map(|run| run.join().unwrap())
                .collect()
        });
        assert_eq!(growing, Vec::<String>::new());
    }
}
