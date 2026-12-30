//! Human-oriented summaries of audit trees.

use std::fmt;

use serde::Serialize;
use serde_json::Value as JsonValue;

use super::{AuditNode, AuditTree, Branch, OutcomeKind};
use crate::ast::NodeId;
use crate::error::written_within;

/// Why an evaluation produced its result, derived from an [`AuditTree`].
///
/// The explanation follows the decisions that mattered:
/// - for a false `and`, the operands that failed;
/// - for a true `or`, the operands that held;
/// - an operand that is no boolean fails or holds as `$boolean` takes its value, and what gave
///   a parenthesised operand its value with it;
/// - for a conditional, the condition and the branch taken;
/// - for filters, how many items passed and a sample of those rejected.
#[derive(Debug, Clone, Serialize)]
pub struct Explanation {
    /// The result of the evaluation as JSON text, or the error; its first 8 MiB, and an ellipsis,
    /// when it is longer. The [header](super::AuditHeader) of the audit holds it whole.
    pub result: String,
    /// The lines of the explanation, in order, with their nesting depth.
    pub lines: Vec<ExplanationLine>,
}

/// One line of an [`Explanation`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplanationLine {
    /// Nesting depth (0 for top-level reasons).
    pub depth: usize,
    /// `Some(true)` for a check that held, `Some(false)` for one that failed: a boolean, or an
    /// operand of `and` or `or` by the value `$boolean` gives it.
    pub passed: Option<bool>,
    /// The text of the line.
    pub text: String,
    /// The annotation `@message`, shown for failed checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The syntax-tree node the line is about: for an annotated field, the one that carries the
    /// annotation.
    pub node: NodeId,
}

/// The bytes of a result that an explanation shows: what its nodes show is as much, by default
/// ([`super::CaptureLimits::max_captured`]), and a longer one, written whole here and again in the
/// text, took a WebAssembly module all the memory it can have (0.41 #18).
const MAX_RESULT: usize = 8 << 20;

/// Explains an audit.
pub fn explain(tree: &AuditTree) -> Explanation {
    use std::io::Write;
    let (mut result, whole) = written_within(MAX_RESULT, |out| {
        match (&tree.header.error, &tree.header.result) {
            (Some(e), _) => write!(out, "error {}: {}", e.code, e.message),
            (None, Some(v)) => crate::json::write_json_text(out, v),
            (None, None) => out.write_all(b"undefined"),
        }
    });
    if !whole {
        result.push('…');
    }
    let mut lines = Vec::new();
    if let Some(root) = &tree.root {
        explain_node(root, 0, None, &mut lines);
    }
    Explanation { result, lines }
}

/// The node that carries the annotation of `n`: a bare field's is on its step, which the path of
/// one step that is the field holds without one (`/** @label … */ customer`).
fn annotated(n: &AuditNode) -> &AuditNode {
    let bare = |n: &AuditNode| n.label.is_none() && n.message.is_none() && n.check_id.is_none();
    let field = |c: &&AuditNode| c.kind == "name" && c.span == n.span && !bare(c);
    match n.kind == "path" && bare(n) {
        true => n.children.iter().find(field).unwrap_or(n),
        false => n,
    }
}

/// Whether a node is shown as a line of its own: labelled checks, comparisons, variable
/// bindings, conditionals, errors and calls returning a boolean. Unlabelled `and`/`or` chains
/// and blocks are flattened into their operands.
fn is_check(n: &AuditNode) -> bool {
    annotated(n).label.is_some()
        || n.operands.is_some()
        || n.binding.is_some()
        || n.branch.is_some()
        || n.outcome == OutcomeKind::Error
        || (n.kind == "function" && n.passed().is_some())
}

fn value_text(v: &Option<JsonValue>) -> String {
    v.as_ref()
        .map_or_else(|| "undefined".into(), crate::json::json_text)
}

fn describe(n: &AuditNode) -> String {
    let mut text = String::new();
    if let Some(label) = &annotated(n).label {
        text.push_str(label);
        text.push_str(" — ");
    }
    text.push_str(&n.source);
    match n.outcome {
        OutcomeKind::Error => {
            if let Some(e) = &n.error {
                text.push_str(&format!(" → error {}: {}", e.code, e.message));
            }
        }
        _ if n.binding.is_some() => text.push_str(&format!(" = {}", value_text(&n.output))),
        _ => text.push_str(&format!(" → {}", value_text(&n.output))),
    }
    if let (Some([l, r]), Some(op)) = (&n.operands, &n.op) {
        text.push_str(&format!(" ({} {op} {})", value_text(l), value_text(r)));
    }
    if n.short_circuited {
        text.push_str(" (right side not evaluated)");
    }
    if let Some(branch) = n.branch {
        text.push_str(match branch {
            Branch::Then => " [then]",
            Branch::Else => " [else]",
            Branch::None => " [no branch]",
        });
    }
    text
}

/// What the operand of an `and` or an `or` decided, which its value, taken as `$boolean` takes
/// it, may not say by itself (`items: []` failed).
#[derive(Clone, Copy)]
struct Judged {
    value: bool,
    /// The node is the operand, shown whatever it is; one below it that gave it its value is
    /// shown when it is a check.
    operand: bool,
}

fn explain_node(
    n: &AuditNode,
    depth: usize,
    judged: Option<Judged>,
    out: &mut Vec<ExplanationLine>,
) {
    if crate::stack::exhausted() {
        return;
    }
    let shown = is_check(n) || judged.is_some_and(|judged| judged.operand);
    let child_depth = if shown { depth + 1 } else { depth };
    let annotated = annotated(n);
    if shown {
        let passed = n.passed().or(judged.map(|judged| judged.value));
        out.push(ExplanationLine {
            depth,
            passed,
            text: describe(n),
            message: (annotated.message.clone()).filter(|_| passed == Some(false)),
            node: annotated.node,
        });
    }
    match deciding(n) {
        Some((children, value)) => {
            for child in children {
                // An unlabelled `and` or `or` below is flattened into its own operands.
                let operand = !is_logical(child);
                let judged = Some(Judged { value, operand });
                crate::stack::grow(|| explain_node(child, child_depth, judged, out));
            }
        }
        None => {
            // Past the tree's limits, the checks that agree with the result.
            let relevant = |c: &&AuditNode| match (n.op.as_deref(), n.passed()) {
                (Some("and"), Some(false)) => c.passed() == Some(false),
                (Some("or"), Some(true)) => c.passed() == Some(true),
                _ => true,
            };
            let given = judged.and_then(|judged| Some((giving(n)?, judged.value)));
            for child in n.children.iter().filter(relevant) {
                if shown && std::ptr::eq(child, annotated) {
                    // Its line is the field's.
                    continue;
                }
                let judged = given
                    .filter(|(giving, _)| std::ptr::eq(child, *giving))
                    .map(|(_, value)| Judged {
                        value,
                        operand: false,
                    });
                crate::stack::grow(|| explain_node(child, child_depth, judged, out));
            }
        }
    }
    filters(n, child_depth, out);
}

/// The recorded node that gave a block or a conditional its value, the last one below it, when
/// it has that value: what the block or the conditional decided, it did
/// (`(/** @label … */ customer) and …`). A variable bound last is no check.
fn giving(n: &AuditNode) -> Option<&AuditNode> {
    if !matches!(n.kind.as_str(), "block" | "condition") {
        return None;
    }
    let last = n.children.last()?;
    let same = last.outcome == n.outcome && value_text(&last.output) == value_text(&n.output);
    (same && last.binding.is_none()).then_some(last)
}

fn is_logical(n: &AuditNode) -> bool {
    n.kind == "binary" && matches!(n.op.as_deref(), Some("and" | "or"))
}

/// The operands that decided an `and` or an `or`, and the value `$boolean` gives each, the
/// node's own: those of a true `and` or a false `or`; of a false `and` or a true `or`, the left
/// one when the right was not evaluated, else the right one. Their values need not be booleans
/// (`items and …` with `items: []`). `None` for another node, and when the operands are not
/// the node's recorded children, as in a tree truncated by its limits.
fn deciding(n: &AuditNode) -> Option<(&[AuditNode], bool)> {
    let value = n.passed()?;
    let both = match n.op.as_deref() {
        Some("and") => value,
        Some("or") => !value,
        _ => return None,
    };
    if !is_logical(n) {
        return None;
    }
    match (n.short_circuited, n.children.len()) {
        (true, 1) => Some((&n.children, value)),
        (false, 2) if both => Some((&n.children, value)),
        (false, 2) => Some((&n.children[1..], value)),
        _ => None,
    }
}

fn filters(n: &AuditNode, depth: usize, out: &mut Vec<ExplanationLine>) {
    for f in &n.filters {
        let mut text = String::new();
        if let Some(label) = &f.label {
            text.push_str(label);
            text.push_str(" — ");
        }
        text.push_str(&format!(
            "[{}]: {} of {} items passed",
            f.source, f.passed, f.tested
        ));
        if !f.rejected.is_empty() {
            let sample: Vec<String> = f.rejected.iter().map(crate::json::json_text).collect();
            text.push_str(&format!("; rejected: {}", sample.join(", ")));
        }
        out.push(ExplanationLine {
            depth,
            passed: None,
            text,
            message: None,
            node: f.node,
        });
    }
}

impl fmt::Display for Explanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "result: {}", self.result)?;
        for line in &self.lines {
            let mark = match line.passed {
                Some(true) => "✔",
                Some(false) => "✘",
                None => "•",
            };
            writeln!(f, "{}{mark} {}", "  ".repeat(line.depth), line.text)?;
            if let Some(message) = &line.message {
                writeln!(f, "{}    {message}", "  ".repeat(line.depth))?;
            }
        }
        Ok(())
    }
}
