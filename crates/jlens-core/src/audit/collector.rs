//! Builds an [`AuditTree`] from evaluation events.

use serde_json::Value as JsonValue;
use web_time::Instant;

use super::{
    AuditError, AuditHeader, AuditLevel, AuditNode, AuditOptions, AuditTree, Branch, EvalInfo,
    FilterAudit, MAX_TREE_DEPTH, Outcome, OutcomeKind, Tracer, ValueRef, describe, fnv1a, snippet,
};
use crate::ast::{BinaryOp, Node, NodeKind};

/// A [`Tracer`] that records an [`AuditTree`].
///
/// Usually created by [`crate::Expression::evaluate_audited`]; use it directly to combine
/// auditing with your own tracer.
pub struct AuditCollector {
    options: AuditOptions,
    source: String,
    input_hash: String,
    timestamp: f64,
    started: Option<Instant>,
    steps: u64,
    /// A frame for each node entered and not yet left.
    stack: Vec<Frame>,
    /// The recorded nodes whose parent is not left yet, in the order they were left: a frame's
    /// recorded descendants are those from its `start` on, which become its children when it is
    /// recorded, and stay for its parent when it is not, at no cost (0.39 #19).
    pending: Vec<AuditNode>,
    root: Option<AuditNode>,
    node_count: usize,
    truncated: bool,
    /// Depth of nested predicate filters; in `Decisions` mode nothing is recorded inside them,
    /// only the filter statistics.
    filter_depth: usize,
    result: Option<JsonValue>,
    error: Option<AuditError>,
}

/// A node entered: what its events told, until it is left and its [`AuditNode`] made, if it
/// is recorded.
struct Frame {
    /// The context value, with [`AuditLevel::Full`].
    input: Option<JsonValue>,
    operands: Option<[Option<JsonValue>; 2]>,
    short_circuited: bool,
    branch: Option<Branch>,
    binding: Option<String>,
    filters: Vec<FilterAudit>,
    suppressed: bool,
    decision: bool,
    /// The node is an `and` or an `or`, whose operands are recorded.
    logical: bool,
    /// The levels of the node's recorded descendants, at most [`MAX_TREE_DEPTH`] - 1.
    below: usize,
    /// Where the node's recorded descendants start in [`AuditCollector::pending`].
    start: usize,
}

impl Frame {
    /// Drops what the frame captured without recursion (see [`crate::drop_json`]), for a frame
    /// that is not recorded: its values are as deep as [`super::CaptureLimits::max_depth`] lets them.
    fn discard(self) {
        let operands = self.operands.into_iter().flatten().flatten();
        let rejected = self.filters.into_iter().flat_map(|filter| filter.rejected);
        self.input
            .into_iter()
            .chain(operands)
            .chain(rejected)
            .for_each(crate::drop_json);
    }
}

impl AuditCollector {
    /// A collector for an evaluation of `input` (used for the header's input hash).
    pub fn new(options: AuditOptions, input: Option<&JsonValue>) -> Self {
        let input_text = input.map(super::deep::text).unwrap_or_default();
        AuditCollector {
            options,
            source: String::new(),
            input_hash: fnv1a(&input_text),
            timestamp: 0.0,
            started: None,
            steps: 0,
            stack: Vec::new(),
            pending: Vec::new(),
            root: None,
            node_count: 0,
            truncated: false,
            filter_depth: 0,
            result: None,
            error: None,
        }
    }

    /// The finished audit.
    pub fn finish(self) -> AuditTree {
        AuditTree {
            header: AuditHeader {
                engine: concat!("jlens-core ", env!("CARGO_PKG_VERSION")).into(),
                expression_hash: fnv1a(&self.source),
                input_hash: self.input_hash,
                timestamp: crate::datetime::iso_instant(self.timestamp).unwrap_or_default(),
                duration_ms: self
                    .started
                    .map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0),
                steps: self.steps,
                level: self.options.level,
                result: self.result,
                error: self.error,
            },
            root: self.root,
            node_count: self.node_count,
            truncated: self.truncated,
        }
    }

    fn level(&self) -> AuditLevel {
        self.options.level
    }

    fn top(&mut self) -> Option<&mut Frame> {
        self.stack.last_mut()
    }

    /// The record of a node left: its description, read from the node now that it is known to
    /// be recorded, what its events told, its value and its recorded descendants.
    fn record(
        &mut self,
        node: &Node,
        frame: Frame,
        outcome: OutcomeKind,
        output: Option<JsonValue>,
        error: Option<AuditError>,
    ) -> AuditNode {
        let (kind, op) = describe(node);
        let annotation = node.annotation.as_deref();
        AuditNode {
            node: node.id,
            kind: kind.to_owned(),
            op,
            span: node.span,
            source: snippet(&self.source, node.span, self.options.limits.max_source),
            label: annotation.and_then(|a| a.label.clone()),
            message: annotation.and_then(|a| a.message.clone()),
            check_id: annotation.and_then(|a| a.id.clone()),
            input: frame.input,
            output,
            outcome,
            error,
            operands: frame.operands,
            short_circuited: frame.short_circuited,
            branch: frame.branch,
            binding: frame.binding,
            filters: frame.filters,
            children: self.pending.split_off(frame.start),
        }
    }
}

/// Nodes that decide: comparisons, `and`/`or`, conditionals and bindings.
fn is_decision(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Binary { op, .. } => matches!(
            op,
            BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge
                | BinaryOp::In
                | BinaryOp::And
                | BinaryOp::Or
        ),
        NodeKind::Condition { .. } | NodeKind::Fallback { .. } | NodeKind::Bind { .. } => true,
        _ => false,
    }
}

impl Tracer for AuditCollector {
    fn begin(&mut self, info: &EvalInfo) {
        self.source = info.source.to_owned();
        self.timestamp = info.timestamp;
        self.started = Some(Instant::now());
    }

    fn enter(&mut self, node: &Node, input: ValueRef<'_>) {
        if self.level() == AuditLevel::Off {
            return;
        }
        let suppressed = self.filter_depth > 0 && self.level() == AuditLevel::Decisions;
        // An operand of `and` or `or` is recorded, whatever its value: one that is not a
        // boolean can decide (`items and …` with `items: []`), and `explain` shows it.
        let operand = self.stack.last().is_some_and(|f| f.logical);
        // A tree already full records no node but the root, so its input is not read.
        let full = !self.stack.is_empty() && self.node_count + 1 >= self.options.limits.max_nodes;
        self.stack.push(Frame {
            input: (self.level() == AuditLevel::Full && !full)
                .then(|| input.capture(&self.options.limits))
                .flatten(),
            operands: None,
            short_circuited: false,
            branch: None,
            binding: None,
            filters: Vec::new(),
            suppressed,
            decision: is_decision(node) || node.annotation.is_some() || operand,
            logical: matches!(
                node.kind,
                NodeKind::Binary {
                    op: BinaryOp::And | BinaryOp::Or,
                    ..
                }
            ),
            below: 0,
            start: self.pending.len(),
        });
    }

    fn exit(&mut self, node: &Node, outcome: Outcome<'_>) {
        let Some(mut frame) = self.stack.pop() else {
            return;
        };
        if frame.suppressed {
            frame.discard();
            return;
        }
        let limits = self.options.limits;
        let (kind, value, error) = match outcome {
            Outcome::Value(v) => {
                let kind = match v.as_bool() {
                    Some(true) => OutcomeKind::True,
                    Some(false) => OutcomeKind::False,
                    None if v.is_undefined() => OutcomeKind::Undefined,
                    None => OutcomeKind::Value,
                };
                (kind, Some(v), None)
            }
            Outcome::Error(e) => (OutcomeKind::Error, None, Some(e.into())),
        };
        let is_root = self.stack.is_empty();
        let record = match self.level() {
            AuditLevel::Off => false,
            AuditLevel::Full => true,
            AuditLevel::Decisions => {
                is_root
                    || frame.decision
                    || matches!(
                        kind,
                        OutcomeKind::True | OutcomeKind::False | OutcomeKind::Error
                    )
                    || !frame.filters.is_empty()
            }
        };
        // Keep one slot for the root, which is always recorded. A node dropped for a limit is
        // collapsed like one not recorded, so its recorded descendants stay in the tree. One that
        // would put the root more than `MAX_TREE_DEPTH` levels above its lowest descendant is
        // dropped too: code walks the tree by recursion, serializing it, dropping it and
        // converting it in each package (0.38 #14).
        let dropped = record
            && !is_root
            && (self.node_count + 1 >= limits.max_nodes || frame.below + 2 > MAX_TREE_DEPTH);
        if dropped {
            self.truncated = true;
        }
        if record && !dropped {
            // The value is captured once the node is known to be recorded: a recursion that
            // builds a string grew quadratic under audit, each node it left reading the
            // string's first characters for nothing (0.39 #19).
            let output = value.and_then(|v| v.capture(&limits));
            let below = frame.below;
            let recorded = self.record(node, frame, kind, output, error);
            self.node_count += 1;
            match self.stack.last_mut() {
                Some(parent) => {
                    parent.below = parent.below.max(below + 1);
                    self.pending.push(recorded);
                }
                None => self.root = Some(recorded),
            }
        } else if let Some(parent) = self.stack.last_mut() {
            // Collapse: the parent adopts this node's recorded descendants, which stay where
            // they are in `pending`, and its filters. A filter of a predicate the parent holds
            // already adds to it: the root of `[1..12000].([1][false])` gathered 9,501 of one
            // predicate beside a truncated tree (0.38 #31).
            for filter in std::mem::take(&mut frame.filters) {
                match parent.filters.iter_mut().find(|f| f.node == filter.node) {
                    Some(held) => {
                        held.tested += filter.tested;
                        held.passed += filter.passed;
                        let room = limits.max_rejected.saturating_sub(held.rejected.len());
                        let mut rejected = filter.rejected.into_iter();
                        held.rejected.extend(rejected.by_ref().take(room));
                        rejected.for_each(crate::drop_json);
                    }
                    None => parent.filters.push(filter),
                }
            }
            parent.below = parent.below.max(frame.below);
            frame.discard();
        } else {
            frame.discard();
        }
    }

    fn operands(&mut self, _node: &Node, lhs: ValueRef<'_>, rhs: ValueRef<'_>) {
        let limits = self.options.limits;
        if let Some(top) = self.top() {
            top.operands = Some([lhs.capture(&limits), rhs.capture(&limits)]);
        }
    }

    fn short_circuit(&mut self, _node: &Node) {
        if let Some(top) = self.top() {
            top.short_circuited = true;
        }
    }

    fn branch(&mut self, _node: &Node, taken: Branch) {
        if let Some(top) = self.top() {
            top.branch = Some(taken);
        }
    }

    fn bind(&mut self, _node: &Node, name: &str, _value: ValueRef<'_>) {
        if let Some(top) = self.top() {
            top.binding = Some(format!("${name}"));
        }
    }

    fn filter_begin(&mut self, predicate: &Node) {
        self.filter_depth += 1;
        if self.level() == AuditLevel::Off || self.filter_depth > 1 {
            return;
        }
        let source = snippet(&self.source, predicate.span, self.options.limits.max_source);
        let annotation = predicate.annotation.as_deref();
        let label = annotation.and_then(|a| a.label.clone());
        let check_id = annotation.and_then(|a| a.id.clone());
        if let Some(top) = self.top()
            && !top.filters.iter().any(|f| f.node == predicate.id)
        {
            top.filters.push(FilterAudit {
                node: predicate.id,
                source,
                label,
                check_id,
                tested: 0,
                passed: 0,
                rejected: Vec::new(),
            });
        }
    }

    fn filter_item(&mut self, predicate: &Node, _index: usize, item: ValueRef<'_>, passed: bool) {
        if self.filter_depth != 1 {
            return;
        }
        let limits = self.options.limits;
        if let Some(top) = self.top()
            && let Some(f) = top.filters.iter_mut().find(|f| f.node == predicate.id)
        {
            f.tested += 1;
            if passed {
                f.passed += 1;
            } else if f.rejected.len() < limits.max_rejected
                && let Some(v) = item.capture(&limits)
            {
                f.rejected.push(v);
            }
        }
    }

    fn filter_end(&mut self, _predicate: &Node) {
        self.filter_depth = self.filter_depth.saturating_sub(1);
    }

    fn steps(&mut self, steps: u64) {
        self.steps = steps;
    }

    fn end(&mut self, outcome: Outcome<'_>) {
        match outcome {
            Outcome::Value(v) => self.result = v.to_json(),
            Outcome::Error(e) => self.error = Some(e.into()),
        }
    }
}
