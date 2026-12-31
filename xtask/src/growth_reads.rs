//! The forms of `benches/growth.json` under `reads`: expressions whose analysis, by
//! `Expression::reads` and `Expression::sites_with`, is to take about twice the time for twice the
//! text. `cargo xtask growth` times them, and this is also a module of the unit tests of `jlens-core`,
//! which count what the analysis looks at in each, at one size and at twice it.
//!
//! A form is written once for all the sizes. In its `expr`, `«` and `»` hold a piece that is there `n`
//! times, one after another, in which `{i}` is its place, `{j}` the place after it, the first after the
//! last, and `{k}` its place from the end: what opens a nest is one piece, and what closes it another.
//! It runs at its `sizes`, each twice the one before, or at [`SIZES`]: a piece that nests with each
//! repetition stops at the parser's limit of 1,000 levels. `bounded` says why the work is a product of
//! two sizes of the form, up to a limit: the tests leave it out.

use serde_json::Value;

/// The sizes of a form that names none.
const SIZES: [usize; 4] = [100, 200, 400, 800];

/// One of the `reads` of `benches/growth.json`.
pub struct Form {
    pub name: String,
    pub sizes: Vec<usize>,
    pub bounded: Option<String>,
    expr: String,
}

/// The forms of `spec`, the text of `benches/growth.json`.
pub fn forms(spec: &str) -> Vec<Form> {
    let spec: Value = serde_json::from_str(spec).expect("JSON");
    let forms = spec["reads"].as_array().expect("the `reads`");
    let text = |form: &Value, member: &str| form[member].as_str().expect(member).to_owned();
    let size = |n: &Value| n.as_u64().expect("a size") as usize;
    (forms.iter())
        .map(|form| Form {
            name: text(form, "name"),
            sizes: (form["sizes"].as_array())
                .map_or(SIZES.to_vec(), |sizes| sizes.iter().map(size).collect()),
            bounded: form["bounded"].as_str().map(str::to_owned),
            expr: text(form, "expr"),
        })
        .collect()
}

impl Form {
    /// The expression at size `n`.
    pub fn written(&self, n: usize) -> String {
        let mut out = String::new();
        let mut rest = self.expr.as_str();
        while let Some((before, piece)) = rest.split_once('«') {
            let (piece, after) = piece.split_once('»').expect("a piece ends");
            out.push_str(before);
            for i in 0..n {
                let places = [("{i}", i), ("{j}", (i + 1) % n), ("{k}", n - 1 - i)];
                let piece = (places.iter()).fold(piece.to_owned(), |piece, (mark, place)| {
                    piece.replace(mark, &place.to_string())
                });
                out.push_str(&piece);
            }
            rest = after;
        }
        out.push_str(rest);
        out
    }
}
