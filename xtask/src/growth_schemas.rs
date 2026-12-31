//! The program `cargo xtask growth --schema` builds against the `jlens-schema` of the working tree
//! or of a revision: how the time of loading a schema, and of what the language service answers
//! over it, grows with the schema and with the text.
//!
//! Usage: `probe <growth.json> <sizes> [case]...`. The forms are the `schemas` of
//! `benches/growth.json`, and each runs at each size as many times as [`MIN_TIME`] takes. It
//! prints, for each, the fastest times in microseconds and, for each step between two sizes, the
//! exponent of the growth, as `cargo xtask growth` does for an evaluation.
//!
//! It is also a module of the unit tests of `jlens-schema`, which count what each form looks at at
//! one size and at twice it, and the bytes of what is answered: a form listed is held to growing with
//! its input in CI, where no time is measured.
//!
//! A form is written once for all the sizes. In each of its texts, `«` and `»` hold a piece that
//! is there `n` times, with commas between, in which `{i}` is its place and `{j}` the place after
//! it, the first after the last. A schema or a sample has `'` for `"`. The members of a form:
//!
//! - `schema`: a JSON Schema. Its load is what is measured, where the form has no `ask`;
//! - `samples`: an array of values, of which a schema is inferred;
//! - `ask`: what the service over the schema is asked for: the `diagnostics` of `text`, `complete`
//!   or `hover` at its end, its `uses`, its `rename` by the `renames`, an object of new paths, the
//!   `fields` of the schema, or the `changes` from the uses of `text` over the schema to those over
//!   the schema `after`;
//! - `variables`, `functions`: the names declared to the service, one piece;
//! - `answer`: how much is answered, a number or `"n"`, which the tests check: the definitions that
//!   a load keeps, the fields inferred, the diagnostics, the values offered or else the fields, the
//!   paths used, the names renamed and the places unsure, the fields listed, or 1 where something
//!   changes;
//! - `bounded`: why the work is a product of two sizes of the form, which the budget of a load or
//!   of an answer bounds: the tests leave it out.

use std::hint::black_box;
use std::time::{Duration, Instant};
use std::{env, fs};

use jlens_core::Expression;
use jlens_schema::{CompletionKind, FunctionDecl, LanguageService, Schema, SchemaLoader, Uses};
use serde_json::Value;

/// What a size's time is measured for: at least this long, and at least [`MIN_RUNS`] runs.
const MIN_TIME: Duration = Duration::from_millis(40);
const MIN_RUNS: usize = 3;

/// A form that takes longer than this at a size stops there.
const BUDGET: Duration = Duration::from_secs(4);

/// An exponent past this is told at the end. Linear code reads up to about 1.4 between two sizes
/// that leave a cache, as thousands of shapes do.
const MARK: f64 = 1.4;

pub fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let [spec, sizes, wanted @ ..] = args.as_slice() else {
        panic!("usage: probe <growth.json> <sizes> [case]...");
    };
    let spec = fs::read_to_string(spec).expect("the forms");
    let sizes: Vec<usize> = (sizes.split(','))
        .map(|n| n.parse().expect("a size"))
        .collect();
    let header: Vec<String> = sizes.iter().map(usize::to_string).collect();
    println!("form\t{}\texponents", header.join("\t"));
    let mut marked = Vec::new();
    for form in forms(&spec) {
        if !wanted.is_empty() && !wanted.iter().any(|w| form.name().contains(w.as_str())) {
            continue;
        }
        let mut times: Vec<f64> = Vec::new();
        for n in &sizes {
            let time = form.fastest(*n);
            times.push(time.as_secs_f64());
            if time > BUDGET {
                break;
            }
        }
        let steps = times.windows(2).zip(sizes.windows(2));
        let exponents: Vec<f64> = steps
            .map(|(t, n)| (t[1] / t[0]).ln() / (n[1] as f64 / n[0] as f64).ln())
            .collect();
        let mut cells: Vec<String> = times.iter().map(|t| format!("{:.1}", t * 1e6)).collect();
        cells.resize(sizes.len(), "-".to_owned());
        let list: Vec<String> = exponents.iter().map(|e| format!("{e:.2}")).collect();
        let note = form
            .bounded()
            .map_or(String::new(), |why| format!(" (bounded: {why})"));
        println!(
            "{}\t{}\t{}{note}",
            form.name(),
            cells.join("\t"),
            list.join(" ")
        );
        if exponents.last().is_some_and(|e| *e > MARK) {
            marked.push(format!("{}: {}{note}", form.name(), list.join(" ")));
        }
    }
    println!("\npast {MARK} at the last step:");
    marked.iter().for_each(|line| println!("  {line}"));
}

/// The forms of `spec`, the text of `benches/growth.json`.
pub fn forms(spec: &str) -> Vec<Form> {
    let mut spec: Value = serde_json::from_str(spec).expect("JSON");
    let Value::Array(forms) = spec["schemas"].take() else {
        panic!("no `schemas`");
    };
    forms.into_iter().map(Form).collect()
}

/// One of the `schemas` of `benches/growth.json`.
pub struct Form(Value);

/// A form of a size, whose work is all that is left to do.
pub enum Ready {
    Load(Value),
    Infer(Vec<Value>),
    Diagnostics(LanguageService, String),
    Complete(LanguageService, String),
    Hover(LanguageService, String),
    Uses(LanguageService, Expression),
    Rename(LanguageService, Expression, Vec<(String, String)>),
    Fields(LanguageService),
    Changes([Uses; 2]),
}

impl Form {
    pub fn name(&self) -> &str {
        self.text("name").expect("a name")
    }

    /// Why the form grows faster than its input, where it does.
    pub fn bounded(&self) -> Option<&str> {
        self.text("bounded")
    }

    /// How much is answered at size `n`, where the form tells.
    pub fn answer(&self, n: usize) -> Option<usize> {
        match &self.0["answer"] {
            Value::Null => None,
            Value::String(all) if all == "n" => Some(n),
            answer => Some(answer.as_u64().expect("a number or \"n\"") as usize),
        }
    }

    fn text(&self, member: &str) -> Option<&str> {
        self.0
            .get(member)
            .map(|text| text.as_str().expect("a text"))
    }

    fn written(&self, member: &str, n: usize) -> Option<String> {
        self.text(member).map(|text| written(text, n))
    }

    fn json(&self, member: &str, n: usize) -> Option<Value> {
        let text = self.written(member, n)?.replace('\'', "\"");
        Some(serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", self.name())))
    }

    /// The form of size `n`.
    pub fn ready(&self, n: usize) -> Ready {
        if let Some(samples) = self.json("samples", n) {
            return Ready::Infer(samples.as_array().expect("an array").clone());
        }
        let schema = self.json("schema", n);
        let Some(ask) = self.text("ask") else {
            return Ready::Load(schema.expect("a schema"));
        };
        let text = self.written("text", n).unwrap_or_default();
        let uses = |service: &LanguageService| service.uses_of(&compiled(&text));
        let service = self.service(schema, n);
        match ask {
            "diagnostics" => Ready::Diagnostics(service, text),
            "complete" => Ready::Complete(service, text),
            "hover" => Ready::Hover(service, text),
            "uses" => Ready::Uses(service, compiled(&text)),
            "rename" => {
                let Some(Value::Object(renames)) = self.json("renames", n) else {
                    panic!("{}: an object of new paths", self.name());
                };
                let new = |path: Value| path.as_str().expect("a path").to_owned();
                let renames = renames.into_iter().map(|(old, path)| (old, new(path)));
                Ready::Rename(service, compiled(&text), renames.collect())
            }
            "fields" => Ready::Fields(service),
            "changes" => {
                let after = self.service(self.json("after", n), n);
                Ready::Changes([uses(&service), uses(&after)])
            }
            other => panic!("{}: nothing to ask for as {other:?}", self.name()),
        }
    }

    fn service(&self, schema: Option<Value>, n: usize) -> LanguageService {
        let load = |schema: Value| Schema::from_json_schema(&schema).expect("a schema");
        let mut service = LanguageService::new(schema.map(load));
        let names = |member: &str| self.text(member).map(|name| pieces(name, n));
        for name in names("variables").into_iter().flatten() {
            service = service.with_variable(name, None);
        }
        for name in names("functions").into_iter().flatten() {
            service = service.with_function(FunctionDecl::new(name, "").signature("<n:n>"));
        }
        service
    }

    /// The fastest time of the form of size `n`.
    fn fastest(&self, n: usize) -> Duration {
        let mut fastest = Duration::MAX;
        let (mut spent, mut runs) = (Duration::ZERO, 0);
        while runs < MIN_RUNS || spent < MIN_TIME {
            let ready = self.ready(n);
            let start = Instant::now();
            black_box(ready.run());
            let time = start.elapsed();
            fastest = fastest.min(time);
            spent += time;
            runs += 1;
            // A run this long says what it can: the next size is what matters.
            if time > BUDGET / 4 {
                break;
            }
        }
        fastest
    }
}

impl Ready {
    /// Does the work, and answers with how much it told ([`Form::answer`]).
    pub fn run(&self) -> usize {
        match self {
            Ready::Load(schema) => {
                let (schema, _) = SchemaLoader::new().load(schema).expect("a schema");
                schema.definitions.len()
            }
            Ready::Infer(samples) => Schema::infer(samples).root.fields.len(),
            Ready::Diagnostics(service, text) => service.diagnostics(text).len(),
            Ready::Complete(service, text) => {
                let offered = service.complete(text, text.len()).items;
                let count = |kind| offered.iter().filter(|item| item.kind == kind).count();
                match count(CompletionKind::Value) {
                    0 => count(CompletionKind::Field),
                    values => values,
                }
            }
            Ready::Hover(service, text) => service.hover(text, text.len()).iter().count(),
            Ready::Uses(service, expression) => {
                service.uses_of(expression).input.iter().flatten().count()
            }
            Ready::Rename(service, expression, renames) => {
                let renames = renames.iter().map(|(old, new)| (old, new));
                let renamed = service.rename(expression, renames).expect("renames");
                renamed.edits.len() + renamed.unsure.len()
            }
            Ready::Fields(service) => service.fields().len(),
            Ready::Changes([before, after]) => usize::from(!before.changes(after).is_empty()),
        }
    }

    /// The bytes in JSON of an answer that tells of many places, or of a list that is offered.
    pub fn length(&self) -> usize {
        let json = match self {
            Ready::Complete(service, text) => {
                serde_json::to_string(&service.complete(text, text.len()))
            }
            Ready::Uses(service, expression) => serde_json::to_string(&service.uses_of(expression)),
            Ready::Fields(service) => serde_json::to_string(&service.fields()),
            Ready::Changes([before, after]) => serde_json::to_string(&before.changes(after)),
            _ => return 0,
        };
        json.expect("JSON").len()
    }
}

fn compiled(text: &str) -> Expression {
    Expression::compile(text).expect("an expression")
}

/// The text of a form at size `n`.
fn written(text: &str, n: usize) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, piece)) = rest.split_once('«') {
        let (piece, after) = piece.split_once('»').expect("a piece ends");
        out.push_str(before);
        for (at, piece) in pieces(piece, n).enumerate() {
            out.push_str(if at == 0 { "" } else { ", " });
            out.push_str(&piece);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// What a piece is in each of its `n` places.
fn pieces(piece: &str, n: usize) -> impl Iterator<Item = String> {
    (0..n).map(move |i| {
        let next = (i + 1) % n;
        piece
            .replace("{i}", &i.to_string())
            .replace("{j}", &next.to_string())
    })
}
