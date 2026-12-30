//! Builds an [`AuditTree`] from evaluation events.

use serde_json::Value as JsonValue;
use web_time::Instant;

use super::source::SourceText;
use super::{
    AuditError, AuditHeader, AuditLevel, AuditNode, AuditOptions, AuditTree, Branch, EvalInfo,
    FilterAudit, Fnv1a, MAX_TREE_DEPTH, Outcome, OutcomeKind, Room, Tracer, ValueRef, describe,
    fnv1a,
};
use crate::ast::{BinaryOp, Node, NodeKind};

/// A [`Tracer`] that records an [`AuditTree`].
///
/// Usually created by [`crate::Expression::evaluate_audited`]; use it directly to combine
/// auditing with your own tracer.
pub struct AuditCollector {
    options: AuditOptions,
    /// What the nodes and the filters may still capture.
    room: Room,
    /// The expression's text, which each node recorded takes its own from.
    source: SourceText,
    expression_hash: String,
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
    /// The nodes entered past [`AuditCollector::most_frames`] and not yet left, which have no
    /// frame: their events are not recorded, but for their filters, which go to the last frame
    /// as those of a node not recorded go to its parent.
    overflow: usize,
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
    /// The node can be recorded: it is not suppressed, and the tree had room when it was
    /// entered. Its operands are captured only then.
    capture: bool,
    decision: bool,
    /// The node is an `and` or an `or`, whose operands are recorded.
    logical: bool,
    /// The levels of the node's recorded descendants, at most [`MAX_TREE_DEPTH`] - 1.
    below: usize,
    /// Where the node's recorded descendants start in [`AuditCollector::pending`].
    start: usize,
}

/// Drops what the frame captured without recursion (see [`crate::drop_json`]): its values are as
/// deep as [`super::CaptureLimits::max_depth`] lets them. [`AuditCollector::record`] takes those
/// of a frame that is recorded.
impl Drop for Frame {
    fn drop(&mut self) {
        let operands = self.operands.take().into_iter().flatten().flatten();
        let filters = std::mem::take(&mut self.filters).into_iter();
        (self.input.take().into_iter())
            .chain(operands)
            .chain(filters.flat_map(|filter| filter.rejected))
            .for_each(crate::drop_json);
    }
}

/// Drops what a collector that did not finish recorded without recursion, as
/// [`super::drop_tree`] drops a tree: [`AuditCollector::finish`] takes it all.
impl Drop for AuditCollector {
    fn drop(&mut self) {
        if let Some(result) = self.result.take() {
            crate::drop_json(result);
        }
        let mut nodes = std::mem::take(&mut self.pending);
        nodes.extend(self.root.take());
        super::drop_nodes(nodes);
    }
}

impl AuditCollector {
    /// A collector for an evaluation of `input` (used for the header's input hash).
    pub fn new(options: AuditOptions, input: Option<&JsonValue>) -> Self {
        // As `serde_json` writes it, so that the hash of an input does not change with jlens.
        let mut input_hash = Fnv1a::new();
        if let Some(input) = input {
            let _ = crate::json::write_serde_text(&mut input_hash, input);
        }
        AuditCollector {
            options,
            room: Room::new(&options.limits),
            source: SourceText::default(),
            expression_hash: fnv1a(""),
            input_hash: input_hash.finish(),
            timestamp: 0.0,
            started: None,
            steps: 0,
            stack: Vec::new(),
            pending: Vec::new(),
            root: None,
            node_count: 0,
            truncated: false,
            filter_depth: 0,
            overflow: 0,
            result: None,
            error: None,
        }
    }

    /// The finished audit.
    pub fn finish(mut self) -> AuditTree {
        AuditTree {
            header: AuditHeader {
                engine: concat!("jlens-core ", env!("CARGO_PKG_VERSION")).into(),
                expression_hash: std::mem::take(&mut self.expression_hash),
                input_hash: std::mem::take(&mut self.input_hash),
                timestamp: crate::datetime::iso_instant(self.timestamp).unwrap_or_default(),
                duration_ms: self
                    .started
                    .map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0),
                steps: self.steps,
                level: self.options.level,
                result: self.result.take(),
                error: self.error.take(),
            },
            root: self.root.take(),
            node_count: self.node_count,
            truncated: self.truncated || self.room.cut,
        }
    }

    fn level(&self) -> AuditLevel {
        self.options.level
    }

    /// The frame the events of a node's evaluation go to: none while a node entered past
    /// [`Self::most_frames`] is open.
    fn top(&mut self) -> Option<&mut Frame> {
        match self.overflow {
            0 => self.stack.last_mut(),
            _ => None,
        }
    }

    /// Whether the filter just begun, or testing an item, is counted: at `DECISIONS`, only one
    /// outside every predicate; at `FULL`, each, as each node is recorded (0.40 #30).
    fn counts_filters(&self) -> bool {
        match self.level() {
            AuditLevel::Off => false,
            AuditLevel::Decisions => self.filter_depth == 1,
            AuditLevel::Full => true,
        }
    }

    /// The most frames kept: an audited tail recursion nests a call in the one before for each
    /// call, with no depth limit to stop it (2,000,000 calls took 874 MiB, 0.40 #30). Bounded
    /// as the nodes are, but never below [`MIN_FRAMES`], so that a small `max_nodes` still
    /// reaches the deep nodes of an expression.
    fn most_frames(&self) -> usize {
        self.options.limits.max_nodes.max(MIN_FRAMES)
    }

    /// The record of a node left: its description, read from the node now that it is known to
    /// be recorded, what its events told, how it ended and its recorded descendants.
    fn record(&mut self, node: &Node, mut frame: Frame, outcome: Outcome<'_>) -> AuditNode {
        let limits = &self.options.limits;
        // Its value is captured here, where the node is recorded: a recursion that builds a
        // string grew quadratic under audit, each node it left reading the string's first
        // characters for nothing (0.39 #19).
        let (output, error) = match outcome {
            Outcome::Value(v) => (v.capture_in(limits, &mut self.room), None),
            Outcome::Error(e) => (None, Some(self.room.error(e))),
        };
        let (kind, op) = describe(node);
        let room = &mut self.room;
        let (label, message, check_id) = match node.annotation.as_deref() {
            None => (None, None, None),
            Some(a) => {
                let mut text = |text: &Option<String>| text.as_deref().map(|text| room.text(text));
                (text(&a.label), text(&a.message), text(&a.id))
            }
        };
        AuditNode {
            node: node.id,
            kind: kind.to_owned(),
            op: op.map(|op| room.owned(op)),
            span: node.span,
            source: self.source.at(node.span, limits.max_source),
            label,
            message,
            check_id,
            input: frame.input.take(),
            output,
            outcome: outcome_kind(&outcome),
            error,
            operands: frame.operands.take(),
            short_circuited: frame.short_circuited,
            branch: frame.branch,
            binding: frame.binding.take(),
            filters: std::mem::take(&mut frame.filters),
            children: self.pending.split_off(frame.start),
        }
    }
}

fn outcome_kind(outcome: &Outcome<'_>) -> OutcomeKind {
    match outcome {
        Outcome::Value(v) => match v.as_bool() {
            Some(true) => OutcomeKind::True,
            Some(false) => OutcomeKind::False,
            None if v.is_undefined() => OutcomeKind::Undefined,
            None => OutcomeKind::Value,
        },
        Outcome::Error(_) => OutcomeKind::Error,
    }
}

/// The annotation of a filter's predicate: a bare name's is on its step, the path of one step
/// that holds it having none (`items[/** @label … */ active]`, 0.40 #30).
fn predicate_annotation(predicate: &Node) -> Option<&crate::annotation::Annotation> {
    predicate
        .annotation
        .as_deref()
        .or_else(|| match &predicate.kind {
            NodeKind::Path { steps, .. } if steps.len() == 1 => steps[0].annotation.as_deref(),
            _ => None,
        })
}

/// The frames an [`AuditCollector`] keeps at least, whatever `max_nodes` is.
const MIN_FRAMES: usize = 10_000;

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
        self.expression_hash = fnv1a(info.source);
        if self.level() != AuditLevel::Off {
            self.source = SourceText::new(info.source, info.marks);
        }
        self.timestamp = info.timestamp;
        self.started = Some(Instant::now());
    }

    fn enter(&mut self, node: &Node, input: ValueRef<'_>) {
        if self.level() == AuditLevel::Off {
            return;
        }
        if self.overflow > 0 || self.stack.len() >= self.most_frames() {
            self.overflow += 1;
            return;
        }
        let suppressed = self.filter_depth > 0 && self.level() == AuditLevel::Decisions;
        // An operand of `and` or `or` is recorded, whatever its value: one that is not a
        // boolean can decide (`items and …` with `items: []`), and `explain` shows it.
        let operand = self.stack.last().is_some_and(|f| f.logical);
        // A tree already full records no node but the root, so its input is not read.
        let full = !self.stack.is_empty() && self.node_count + 1 >= self.options.limits.max_nodes;
        self.stack.push(Frame {
            input: match self.level() == AuditLevel::Full && !full {
                true => input.capture_in(&self.options.limits, &mut self.room),
                false => None,
            },
            operands: None,
            short_circuited: false,
            branch: None,
            binding: None,
            filters: Vec::new(),
            suppressed,
            capture: !suppressed && !full,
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
        if self.overflow > 0 {
            // A node that has no frame: the tree is cut if it would have been recorded.
            self.overflow -= 1;
            self.truncated |= match self.level() {
                AuditLevel::Off => false,
                AuditLevel::Full => true,
                AuditLevel::Decisions => {
                    self.filter_depth == 0
                        && (is_decision(node)
                            || node.annotation.is_some()
                            || match outcome {
                                Outcome::Value(v) => v.as_bool().is_some(),
                                Outcome::Error(_) => true,
                            })
                }
            };
            return;
        }
        let Some(mut frame) = self.stack.pop() else {
            return;
        };
        if frame.suppressed {
            return;
        }
        let limits = self.options.limits;
        let is_root = self.stack.is_empty();
        let record = match self.level() {
            AuditLevel::Off => false,
            AuditLevel::Full => true,
            AuditLevel::Decisions => {
                is_root
                    || frame.decision
                    || matches!(
                        outcome_kind(&outcome),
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
            let below = frame.below;
            let recorded = self.record(node, frame, outcome);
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
        }
    }

    fn operands(&mut self, _node: &Node, lhs: ValueRef<'_>, rhs: ValueRef<'_>) {
        // Captured for a node that can be recorded alone: those of a comparison in a predicate
        // at `DECISIONS`, or past the tree's room, were captured to be dropped (0.40 #30).
        if self.top().is_some_and(|top| top.capture) {
            let limits = &self.options.limits;
            let operands = [lhs, rhs].map(|value| value.capture_in(limits, &mut self.room));
            if let Some(top) = self.top() {
                top.operands = Some(operands);
            }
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
        if self.overflow == 0
            && let Some(top) = self.stack.last_mut()
        {
            top.binding = Some(self.room.owned(format!("${name}")));
        }
    }

    fn filter_begin(&mut self, predicate: &Node) {
        self.filter_depth += 1;
        if !self.counts_filters() {
            return;
        }
        // The filter of a node that has no frame goes to the last frame, as the filter of a
        // node not recorded goes to its parent.
        if let Some(top) = self.stack.last_mut()
            && !top.filters.iter().any(|f| f.node == predicate.id)
        {
            let annotation = predicate_annotation(predicate);
            let label = annotation.and_then(|a| a.label.as_deref());
            let check_id = annotation.and_then(|a| a.id.as_deref());
            top.filters.push(FilterAudit {
                node: predicate.id,
                source: (self.source).at(predicate.span, self.options.limits.max_source),
                label: label.map(|label| self.room.text(label)),
                check_id: check_id.map(|id| self.room.text(id)),
                tested: 0,
                passed: 0,
                rejected: Vec::new(),
            });
        }
    }

    fn filter_item(&mut self, predicate: &Node, _index: usize, item: ValueRef<'_>, passed: bool) {
        // A filter tests an undefined value, which filters to nothing, but it is no item: of a
        // field that is not there, `0 of 1 items passed` read as one that failed (0.41 #18).
        if self.filter_depth == 0 || !self.counts_filters() || item.is_undefined() {
            return;
        }
        let limits = &self.options.limits;
        if let Some(top) = self.stack.last_mut()
            && let Some(f) = top.filters.iter_mut().find(|f| f.node == predicate.id)
        {
            f.tested += 1;
            if passed {
                f.passed += 1;
            } else if f.rejected.len() < limits.max_rejected
                && let Some(v) = item.capture_in(limits, &mut self.room)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bindings, Expression, Options};

    /// Forwards the events to a collector, noting the most frames it held and the operands it
    /// captured for frames it does not record.
    struct Probe {
        collector: AuditCollector,
        most_frames: usize,
        wasted_operands: usize,
    }

    impl Tracer for Probe {
        fn begin(&mut self, info: &EvalInfo) {
            self.collector.begin(info);
        }
        fn enter(&mut self, node: &Node, input: ValueRef<'_>) {
            self.collector.enter(node, input);
            self.most_frames = self.most_frames.max(self.collector.stack.len());
        }
        fn exit(&mut self, node: &Node, outcome: Outcome<'_>) {
            self.collector.exit(node, outcome);
        }
        fn operands(&mut self, node: &Node, lhs: ValueRef<'_>, rhs: ValueRef<'_>) {
            self.collector.operands(node, lhs, rhs);
            if self
                .collector
                .stack
                .last()
                .is_some_and(|f| f.suppressed && f.operands.is_some())
            {
                self.wasted_operands += 1;
            }
        }
        fn filter_begin(&mut self, predicate: &Node) {
            self.collector.filter_begin(predicate);
        }
        fn filter_item(&mut self, predicate: &Node, index: usize, item: ValueRef<'_>, ok: bool) {
            self.collector.filter_item(predicate, index, item, ok);
        }
        fn filter_end(&mut self, predicate: &Node) {
            self.collector.filter_end(predicate);
        }
        fn end(&mut self, outcome: Outcome<'_>) {
            self.collector.end(outcome);
        }
    }

    fn probe(src: &str, input: Option<&JsonValue>, options: AuditOptions) -> Probe {
        let expr = Expression::compile(src).unwrap();
        let mut probe = Probe {
            collector: AuditCollector::new(options, input),
            most_frames: 0,
            wasted_operands: 0,
        };
        expr.evaluate_traced(input, &Bindings::new(), &Options::default(), &mut probe)
            .unwrap();
        probe
    }

    /// 0.40 #30: an audited tail recursion kept a frame for each call (2,000,000 calls took
    /// 874 MiB, 6 MiB unaudited): the frames are bounded as the nodes are.
    #[test]
    fn a_tail_recursion_keeps_bounded_frames() {
        let src = r#"(
            $count := function($n) { $n <= 0 ? "done" : $count($n - 1) };
            $count(100000)
        )"#;
        for options in [AuditOptions::decisions(), AuditOptions::full()] {
            let probe = probe(src, None, options);
            assert!(probe.most_frames <= MIN_FRAMES, "{}", probe.most_frames);
            let tree = probe.collector.finish();
            assert!(tree.truncated);
            assert_eq!(tree.node_count, options.limits.max_nodes);
            assert_eq!(tree.header.result, Some("done".into()));
        }
    }

    /// 0.40 #30: a comparison the collector does not record captures no operands, as inside a
    /// predicate at `DECISIONS`.
    #[test]
    fn operands_are_captured_for_recorded_nodes_alone() {
        let input: JsonValue = (0..50).map(|n| serde_json::json!({"n": n})).collect();
        let probe = probe("$[n > 10]", Some(&input), AuditOptions::decisions());
        assert_eq!(probe.wasted_operands, 0);
    }
}
