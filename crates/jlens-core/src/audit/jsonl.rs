//! An event log in JSON Lines format.

use std::io::Write;

use serde_json::{Value as JsonValue, json};

use super::deep::undefined_operands;
use super::{Branch, CaptureLimits, EvalInfo, Outcome, Tracer, ValueRef};
use crate::ast::Node;

/// A [`Tracer`] that writes one JSON object per event to a writer.
///
/// Each line has an `event` field (`begin`, `enter`, `exit`, `operands`, `shortCircuit`,
/// `branch`, `bind`, `filter`, `end`) and the node id and span where relevant. Values are
/// captured within [`CaptureLimits`], each by itself: the log keeps none. One that is undefined is
/// written `null`, with `undefined` beside it, or `undefinedOperands`, as in an
/// [`AuditNode`](super::AuditNode)'s JSON. Write errors stop the log; check
/// [`JsonlTracer::error`].
pub struct JsonlTracer<W: Write> {
    out: W,
    limits: CaptureLimits,
    error: Option<std::io::Error>,
}

impl<W: Write> JsonlTracer<W> {
    /// A tracer writing to `out`.
    pub fn new(out: W, limits: CaptureLimits) -> Self {
        JsonlTracer {
            out,
            limits,
            error: None,
        }
    }

    /// The first write error, if any.
    pub fn error(&self) -> Option<&std::io::Error> {
        self.error.as_ref()
    }

    /// Returns the writer.
    pub fn into_inner(self) -> W {
        self.out
    }

    fn write(&mut self, line: JsonValue) {
        if self.error.is_some() {
            crate::drop_json(line);
            return;
        }
        if let Err(e) = super::deep::write_line(&mut self.out, line) {
            self.error = Some(e);
        }
    }

    fn node(node: &Node) -> JsonValue {
        json!({"node": node.id, "kind": node.type_name(), "span": [node.span.start, node.span.end]})
    }
}

fn outcome_json(outcome: Outcome<'_>, limits: &CaptureLimits) -> JsonValue {
    let mut out = json!({});
    match outcome {
        Outcome::Value(v) => set_value(&mut out, v, limits),
        Outcome::Error(e) => {
            out["error"] = json!({"code": e.code(), "message": e.message()});
        }
    }
    out
}

/// Writes a value in the field `value` of `out`: `null` when it is undefined, as the field
/// `undefined` then tells (0.41 #18).
fn set_value(out: &mut JsonValue, value: ValueRef<'_>, limits: &CaptureLimits) {
    // The value is moved into the object: `json!` would copy it by serializing it, a recursion
    // as deep as `max_depth` lets the value be (0.40 #57).
    out["value"] = value.capture(limits).into();
    if value.is_undefined() {
        out["undefined"] = true.into();
    }
}

impl<W: Write> Tracer for JsonlTracer<W> {
    fn begin(&mut self, info: &EvalInfo) {
        self.write(json!({"event": "begin", "timestamp": info.timestamp as i64}));
    }

    fn enter(&mut self, node: &Node, _input: ValueRef<'_>) {
        let mut line = Self::node(node);
        line["event"] = "enter".into();
        self.write(line);
    }

    fn exit(&mut self, node: &Node, outcome: Outcome<'_>) {
        let mut line = Self::node(node);
        line["event"] = "exit".into();
        line["outcome"] = outcome_json(outcome, &self.limits);
        self.write(line);
    }

    fn operands(&mut self, node: &Node, lhs: ValueRef<'_>, rhs: ValueRef<'_>) {
        let mut line = Self::node(node);
        line["event"] = "operands".into();
        let [lhs, rhs] = [lhs, rhs].map(|value| value.capture(&self.limits));
        let undefined = undefined_operands([lhs.as_ref(), rhs.as_ref()]);
        line["lhs"] = lhs.into();
        line["rhs"] = rhs.into();
        if let Some(undefined) = undefined {
            line["undefinedOperands"] = json!(undefined);
        }
        self.write(line);
    }

    fn short_circuit(&mut self, node: &Node) {
        let mut line = Self::node(node);
        line["event"] = "shortCircuit".into();
        self.write(line);
    }

    fn branch(&mut self, node: &Node, taken: Branch) {
        let mut line = Self::node(node);
        line["event"] = "branch".into();
        line["taken"] = serde_json::to_value(taken).unwrap_or_default();
        self.write(line);
    }

    fn bind(&mut self, node: &Node, name: &str, value: ValueRef<'_>) {
        let mut line = Self::node(node);
        line["event"] = "bind".into();
        line["name"] = name.into();
        set_value(&mut line, value, &self.limits);
        self.write(line);
    }

    fn filter_item(&mut self, predicate: &Node, index: usize, item: ValueRef<'_>, passed: bool) {
        let mut line = Self::node(predicate);
        line["event"] = "filter".into();
        line["index"] = index.into();
        line["passed"] = passed.into();
        if item.is_undefined() {
            line["undefined"] = true.into();
        }
        self.write(line);
    }

    fn end(&mut self, outcome: Outcome<'_>) {
        let mut line = json!({"event": "end"});
        line["outcome"] = outcome_json(outcome, &self.limits);
        self.write(line);
    }
}
