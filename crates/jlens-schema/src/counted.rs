//! What the tests count to tell that twice the input takes about twice the work: the values, the
//! shapes and the names that are looked at to unite lists or to find one in them. A count is the
//! same on any machine, where a time is not (`cargo xtask growth --schema` shows the times).

/// The program that times the forms counted here.
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../../xtask/src/growth_schemas.rs"]
mod growth;

/// Counts `n` looks at an item of a list, in a test.
#[inline]
pub(crate) fn looked(n: usize) {
    #[cfg(test)]
    tests::count(n);
    #[cfg(not(test))]
    let _ = n;
}

/// How many looks `run` takes, which fails past [`tests::MOST`]: one whose work doubles at each
/// step would not end.
#[cfg(test)]
pub(crate) fn looks<T>(run: impl FnOnce() -> T) -> usize {
    let before = tests::LOOKED.get();
    tests::LIMIT.set(before + tests::MOST);
    run();
    tests::LIMIT.set(usize::MAX);
    tests::LOOKED.get() - before
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{growth, looks};

    thread_local! {
        pub(super) static LOOKED: Cell<usize> = const { Cell::new(0) };
        pub(super) static LIMIT: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    /// The most looks of one form, a hundred times those of the one that takes the most.
    pub(super) const MOST: usize = 100_000_000;

    pub(super) fn count(n: usize) {
        let looked = LOOKED.get() + n;
        LOOKED.set(looked);
        assert!(looked <= LIMIT.get(), "more than {MOST} looks");
    }

    /// Each form of `benches/growth.json` takes about twice the looks at twice the size, in a load,
    /// in what is inferred and in what the service answers, and its answer is about twice as long.
    #[test]
    fn twice_the_input_takes_about_twice_the_looks() {
        const SIZE: usize = 600;
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../benches/growth.json");
        let forms = growth::forms(&std::fs::read_to_string(path).unwrap());
        let growing = |form: &growth::Form| {
            let [once, twice] = [SIZE, 2 * SIZE].map(|n| {
                let ready = form.ready(n);
                let looks = looks(|| {
                    let answer = ready.run();
                    let told = form.answer(n).unwrap_or(answer);
                    assert_eq!(answer, told, "{} at {n}", form.name());
                });
                (looks, ready.length())
            });
            let grows = |once: usize, twice: usize| twice > once * 9 / 4;
            (once.0 == 0 || grows(once.0, twice.0) || grows(once.1, twice.1)).then(|| {
                let name = form.name();
                format!("{name}: {once:?} looks and bytes of the answer, then {twice:?}")
            })
        };
        // Each thread counts its own.
        let next = AtomicUsize::new(0);
        let take = || forms.get(next.fetch_add(1, Ordering::Relaxed));
        let run = || {
            let counted = std::iter::from_fn(take).filter(|form| form.bounded().is_none());
            counted.filter_map(growing).collect::<Vec<_>>()
        };
        let growing: Vec<String> = std::thread::scope(|scope| {
            let runs = [(); 4].map(|()| scope.spawn(run));
            runs.into_iter()
                .flat_map(|run| run.join().unwrap())
                .collect()
        });
        assert_eq!(growing, Vec::<String>::new());
    }
}
