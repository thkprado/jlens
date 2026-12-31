//! Post-parse processing. Ported from `processAST` and its helpers in jsonata-js
//! `src/parser.js` (MIT).
//!
//! This stage adds semantic structure to the raw parse tree so that the evaluator's job is
//! simpler:
//!
//! * chains of `.` become [`NodeKind::Path`] nodes with a flat list of steps;
//! * predicates become filter [`Stage`]s on steps (or a `predicate` list on other nodes);
//! * `@`, `#`, group-by and order-by become attributes or steps of the path;
//! * parent operators (`%`) are resolved to the step that binds the ancestor;
//! * function calls in tail position of lambdas are wrapped in thunks (tail-call optimisation).
//!
//! In recover mode errors become [`NodeKind::Error`] nodes and diagnostics instead of aborting.

use crate::annotation::Annotation;
use crate::ast::{BinaryOp, FallbackOp, LambdaDef, Param, Slot, TransformDef};
use crate::ast::{Group, Node, NodeKind, SlotId, SortTerm, Span, Stage, TemplatePart, walk_on};
use crate::error::{Error, Result, UNPLACED};
use crate::lexer::Lit;
use crate::offsets::Positions;
use crate::parser::{NODE, Purpose, Raw, RawKind, RawPart, TOO_DEEP_FOR_STACK};
use crate::signature::Signature;
use crate::value::Visits;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) struct Processor<'a, 'p> {
    positions: Positions<'a>,
    purpose: Purpose,
    /// What the work counts: the nodes it makes and those each pass visits.
    visits: &'a mut Visits<'p>,
    /// Whether a variable named `eval` is read, which may be a call of `$eval`.
    names_eval: bool,
    /// Whether the text has a lambda: only then does [`place_params`] find a parameter.
    lambdas: bool,
    pub errors: Vec<Error>,
    pub slots: Vec<Slot>,
}

impl<'a, 'p> Processor<'a, 'p> {
    pub fn new(src: &'a str, purpose: Purpose, visits: &'a mut Visits<'p>) -> Self {
        Processor {
            positions: Positions::new(src),
            purpose,
            visits,
            names_eval: false,
            lambdas: false,
            errors: Vec::new(),
            slots: Vec::new(),
        }
    }

    /// Processes the root of a raw tree and assigns node ids.
    pub fn process_root(&mut self, raw: Raw) -> Result<Node> {
        self.process_body(raw, 0)
    }

    /// Processes the root of a raw tree that is the body of `steps` enclosing path steps: a
    /// parent operator may refer to the inputs of those steps.
    pub fn process_body(&mut self, mut raw: Raw, steps: usize) -> Result<Node> {
        let mut root = self.process(&mut raw)?;
        // The ancestors the root still seeks, each with how many steps out it is.
        let mut sought = Vec::new();
        pass_ancestry(&mut root, &mut sought, self.visits)?;
        let sought: Vec<(SlotId, usize)> = sought
            .into_iter()
            .map(|slot| (slot, usize::try_from(self.slots[slot].level).unwrap_or(0)))
            .collect();
        if sought.iter().any(|(_, level)| !(1..=steps).contains(level)) {
            // The parent of the top-level context cannot be derived.
            let err = self
                .error("S0217", root.span, root.pos)
                .with("token", root.type_name());
            self.report(err)?;
        } else {
            for (slot, level) in sought {
                self.slots[slot].enclosing = level;
            }
        }
        // Final pass: ids, labels of ancestor slots, UTF-16 positions and block frames.
        // The nodes of `$eval`'s text are not the expression's, which an audit describes (0.39
        // #19), and the text may call `$eval` under a name bound outside it.
        let untraced = self.purpose == Purpose::Eval;
        let offsets = (!untraced).then(|| self.positions.offsets());
        let place = |byte| offsets.map_or(UNPLACED, |offsets| offsets.to_utf16(byte));
        let eval = self.names_eval || untraced;
        let slots = &self.slots;
        let visits = &mut *self.visits;
        let mut next_id = 0;
        let walked = root.walk_mut(&mut |node| {
            visits.visit()?;
            node.id = next_id;
            next_id += 1;
            node.untraced = untraced;
            node.position = place(node.pos);
            match &mut node.kind {
                NodeKind::Parent { slot, label } => *label = slots[*slot].label.clone(),
                NodeKind::Template { parts } => {
                    for part in parts {
                        if let TemplatePart::Expr { span, position, .. } = part {
                            *position = place(span.start + 1);
                        }
                    }
                }
                _ => {}
            }
            if let Some(attrs) = node.held_attrs_mut() {
                attrs.ancestor_label = attrs.ancestor.map(|s| slots[s].label.clone());
            }
            node.place_group(place);
            node.trim_attrs();
            mark_frame(node, eval, visits)
        });
        let placed = walked.and_then(|()| match self.lambdas {
            true => place_params(&mut root, None, self.visits),
            // A pass that would do nothing: its steps are counted all the same.
            false => self.visits.add(next_id as usize),
        });
        match placed {
            Ok(()) => Ok(root),
            // The limits of an evaluation stop `$eval`'s; the rest, a short stack alone.
            Err(err) if self.purpose == Purpose::Eval => Err(err),
            Err(_) => Err(self.too_deep(root.span, root.pos)),
        }
    }

    fn error(&self, code: &str, span: Span, pos: usize) -> Error {
        Error::new(code).at(span, self.positions.at(pos))
    }

    /// The room for `nodes` more nodes, no more than the steps left can pay for.
    fn room(&self, nodes: usize) -> usize {
        self.visits.room(nodes.saturating_mul(NODE)) / NODE
    }

    /// Reports an error: recorded in recover mode, returned otherwise.
    fn report(&mut self, err: Error) -> Result<()> {
        if self.purpose == Purpose::Recover {
            self.errors.push(err);
            Ok(())
        } else {
            Err(err)
        }
    }

    /// Reports an error and returns an error node in its place.
    fn fail(&mut self, err: Error) -> Result<Node> {
        let span = err.span().unwrap_or_default();
        let pos = span.end;
        self.report(err.clone())?;
        Ok(Node::new(
            NodeKind::Error {
                error: Box::new(err),
            },
            span,
            pos,
        ))
    }

    #[inline(never)]
    fn process_boxed(&mut self, raw: &mut Raw) -> Result<Box<Node>> {
        // The box is made first and the node written into it: `Box::new` copies its argument
        // (for unwinding, and as an argument on Windows) in this frame, which every level of
        // the recursion passes.
        let slot = Box::new_uninit();
        match self.process(raw) {
            Ok(node) => Ok(Box::write(slot, node)),
            Err(err) => Err(err),
        }
    }

    /// Processes `raw`, leaving a placeholder in its place.
    #[inline(never)]
    fn process(&mut self, raw: &mut Raw) -> Result<Node> {
        if crate::stack::exhausted() {
            return Err(self.too_deep(raw.span, raw.pos));
        }
        self.visits.add(NODE)?;
        crate::stack::grow(|| self.process_inner(raw))
    }

    /// The error of a tree the stack left does not hold: in `$eval`, whose caller took the rest,
    /// the evaluation's own.
    #[cold]
    fn too_deep(&self, span: Span, pos: usize) -> Error {
        if self.purpose == Purpose::Eval {
            return Error::new("D1011");
        }
        Error::new("U1001")
            .with("message", TOO_DEEP_FOR_STACK)
            .at(span, self.positions.at(pos))
    }

    /// Every level of the tree passes this function's frame and that of the function its kind
    /// is processed by, so each stays small (0.40 #40): a kind that holds others has a function
    /// of its own, which writes its result where this one's goes and builds its node out of
    /// line ([`node_seeking`]); where a node already holds its operands in boxes, they are
    /// processed into them ([`process_boxed`](Processor::process_boxed)). A long sum nests a
    /// level for each operator, and past the stack the thread has, each level costs a new
    /// stack segment's pages to touch, which on Windows made compiling it grow faster than its
    /// length. A long path is processed in a loop ([`path`](Processor::path)).
    fn process_inner(&mut self, raw: &mut Raw) -> Result<Node> {
        if raw.keep_array || raw.annotation.is_some() {
            return self.process_marked(raw);
        }
        self.dispatch(raw, &mut None, &mut false)
    }

    /// A node that `[]` or an annotation marks, which are set on its result: out of line, so
    /// that the result it holds is not in [`process_inner`](Processor::process_inner)'s frame.
    #[inline(never)]
    fn process_marked(&mut self, raw: &mut Raw) -> Result<Node> {
        let mut annotation = raw.annotation.take();
        let keep_array = raw.keep_array;
        // A refused group's error node is the result as it is.
        let mut refused = false;
        let mut result = self.dispatch(raw, &mut annotation, &mut refused);
        if let Ok(result) = &mut result
            && !refused
        {
            if keep_array {
                result.attrs_mut().keep_array = true;
            }
            if let Some(a) = annotation {
                result.annotation = Some(a);
            }
        }
        result
    }

    /// Processes `raw` by its kind, the annotation and `[]` aside. A name takes the annotation
    /// for its step; `refused` is set when a group is refused.
    #[inline(always)]
    fn dispatch(
        &mut self,
        raw: &mut Raw,
        annotation: &mut Option<Box<Annotation>>,
        refused: &mut bool,
    ) -> Result<Node> {
        let kind = std::mem::replace(&mut raw.kind, RawKind::Placeholder);
        let (span, pos, keep_array) = (raw.span, raw.pos, raw.keep_array);
        match kind {
            RawKind::Binary { op: ".", lhs, rhs } => self.path(lhs, rhs, span),
            RawKind::Binary { op: "[", lhs, rhs } => self.filter(lhs, rhs, span, pos),
            RawKind::Binary { op: "@", lhs, rhs } => self.focus(lhs, rhs, span, pos, keep_array),
            RawKind::Binary { op: "#", lhs, rhs } => self.index(lhs, rhs, span, pos),
            RawKind::Binary { op, lhs, rhs } => self.binary(op, lhs, rhs, span, pos),
            RawKind::Group { lhs, pairs } => self.group(lhs, pairs, span, pos, refused),
            RawKind::Sort { lhs, terms } => self.sort(lhs, terms, span, pos),
            RawKind::Array { items } => self.array(items, span, pos),
            RawKind::Object { pairs } => self.object(pairs, span, pos),
            RawKind::Negate { expr } => self.negate(expr, span, pos),
            RawKind::Function {
                procedure,
                args,
                partial,
            } => self.function(procedure, args, partial, span, pos),
            RawKind::Lambda {
                params,
                signature,
                body,
            } => self.lambda(params, signature, body, span, pos),
            RawKind::Condition {
                condition,
                then,
                otherwise,
            } => self.condition(condition, then, otherwise, span, pos),
            RawKind::Transform {
                pattern,
                update,
                delete,
            } => self.transform(pattern, update, delete, span, pos),
            RawKind::Block { exprs } => self.block(exprs, span, pos),
            RawKind::Template { parts } => self.template(parts, span, pos),
            RawKind::Error {
                lhs: Some(mut lhs), ..
            } => self.process(&mut lhs),
            kind => self.leaf(kind, span, pos, keep_array, annotation),
        }
    }

    /// A binary operator other than a path, a filter, `@` and `#`: `:=`, `??`, `?:`, `~>`,
    /// arithmetic, comparisons, `and`, `or`, `in`, `&` and `..`.
    #[inline(never)]
    fn binary(
        &mut self,
        op: &'static str,
        mut lhs: Box<Raw>,
        mut rhs: Box<Raw>,
        span: Span,
        pos: usize,
    ) -> Result<Node> {
        let lhs = self.process_boxed(&mut lhs)?;
        let rhs = self.process_boxed(&mut rhs)?;
        binary_node(op, lhs, rhs, span, pos, self.visits)
    }

    /// `lhs{pairs}`, or the error node that refuses a second group on `lhs` (`refused`).
    #[inline(never)]
    fn group(
        &mut self,
        mut lhs: Box<Raw>,
        pairs: Vec<(Raw, Raw)>,
        span: Span,
        pos: usize,
        refused: &mut bool,
    ) -> Result<Node> {
        let mut result = self.process(&mut lhs)?;
        if result.attrs().group.is_some() {
            *refused = true;
            let err = self.error("S0210", span, pos);
            return self.fail(err);
        }
        let pairs = self.pairs(pairs, None)?;
        result.attrs_mut().group = Some(Box::new(Group {
            pairs,
            span: Span::new(pos.saturating_sub(1), span.end),
        }));
        result.span = result.span.to(span);
        Ok(result)
    }

    /// `lhs^(terms)`
    #[inline(never)]
    fn sort(
        &mut self,
        mut lhs: Box<Raw>,
        mut terms: Vec<(bool, Raw)>,
        span: Span,
        pos: usize,
    ) -> Result<Node> {
        let mut result = self.process(&mut lhs)?;
        let mut seeking = Vec::new();
        let terms = self.sort_terms(&mut terms, &mut seeking)?;
        self.add_sort(&mut result, terms, seeking, span, pos)?;
        Ok(result)
    }

    /// The terms of a sort, processed.
    #[inline(never)]
    fn sort_terms(
        &mut self,
        terms: &mut [(bool, Raw)],
        seeking: &mut Vec<SlotId>,
    ) -> Result<Vec<SortTerm>> {
        let mut out = Vec::with_capacity(self.room(terms.len()));
        for (descending, expr) in terms {
            let mut expr = self.process(expr)?;
            pass_ancestry(&mut expr, seeking, self.visits)?;
            out.push(SortTerm {
                descending: *descending,
                expr,
            });
        }
        Ok(out)
    }

    /// `result^(terms)`, both processed.
    #[inline(never)]
    fn add_sort(
        &mut self,
        result: &mut Node,
        terms: Vec<SortTerm>,
        seeking: Vec<SlotId>,
        span: Span,
        pos: usize,
    ) -> Result<()> {
        if !matches!(result.kind, NodeKind::Path { .. }) {
            let step = std::mem::replace(result, placeholder());
            *result = Node::path(vec![step]);
        }
        let mut sort = Node::new(
            NodeKind::Sort { terms },
            Span::new(pos.saturating_sub(1), span.end),
            pos,
        );
        sort.seek(seeking);
        result.steps_mut().expect("path").push(sort);
        self.resolve_ancestry(result)?;
        result.span = result.span.to(span);
        Ok(())
    }

    /// Processes each of `raws` into `out`, adding the parents each seeks to `seeking`.
    #[inline(never)]
    fn process_each(
        &mut self,
        raws: &mut [Raw],
        out: &mut Vec<Node>,
        seeking: &mut Vec<SlotId>,
    ) -> Result<()> {
        out.reserve_exact(self.room(raws.len()));
        for raw in raws {
            let mut node = self.process(raw)?;
            pass_ancestry(&mut node, seeking, self.visits)?;
            out.push(node);
        }
        Ok(())
    }

    #[inline(never)]
    fn array(&mut self, mut items: Vec<Raw>, span: Span, pos: usize) -> Result<Node> {
        let mut seeking = Vec::new();
        let mut out = Vec::new();
        self.process_each(&mut items, &mut out, &mut seeking)?;
        Ok(node_seeking(
            NodeKind::Array { items: out },
            span,
            pos,
            seeking,
        ))
    }

    #[inline(never)]
    fn object(&mut self, pairs: Vec<(Raw, Raw)>, span: Span, pos: usize) -> Result<Node> {
        let mut seeking = Vec::new();
        let pairs = self.pairs(pairs, Some(&mut seeking))?;
        Ok(node_seeking(NodeKind::Object { pairs }, span, pos, seeking))
    }

    #[inline(never)]
    fn negate(&mut self, mut expr: Box<Raw>, span: Span, pos: usize) -> Result<Node> {
        let mut inner = self.process(&mut expr)?;
        if let NodeKind::Number { value } = inner.kind {
            // Fold `-number` into a negative literal.
            let mut node = inner;
            node.kind = NodeKind::Number { value: -value };
            node.span = span;
            Ok(node)
        } else {
            let mut seeking = Vec::new();
            pass_ancestry(&mut inner, &mut seeking, self.visits)?;
            let kind = NodeKind::Negate {
                expr: Box::new(inner),
            };
            Ok(node_seeking(kind, span, pos, seeking))
        }
    }

    /// A call or a partial application.
    #[inline(never)]
    fn function(
        &mut self,
        mut procedure: Box<Raw>,
        mut args: Vec<Raw>,
        partial: bool,
        span: Span,
        pos: usize,
    ) -> Result<Node> {
        let mut seeking = Vec::new();
        let mut out = Vec::new();
        self.process_each(&mut args, &mut out, &mut seeking)?;
        let procedure = self.process_boxed(&mut procedure)?;
        let kind = if partial {
            NodeKind::Partial {
                procedure,
                args: out,
            }
        } else {
            NodeKind::Function {
                procedure,
                args: out,
            }
        };
        Ok(node_seeking(kind, span, pos, seeking))
    }

    #[inline(never)]
    fn lambda(
        &mut self,
        params: Vec<Raw>,
        signature: Option<Box<Signature>>,
        mut body: Box<Raw>,
        span: Span,
        pos: usize,
    ) -> Result<Node> {
        self.lambdas = true;
        self.visits.add(params.len())?;
        let params = params
            .into_iter()
            .map(
                |mut p| match std::mem::replace(&mut p.kind, RawKind::Placeholder) {
                    RawKind::Variable { value } => value,
                    _ => String::new(),
                },
            )
            .collect();
        let body = self.process(&mut body)?;
        Ok(Node::new(
            NodeKind::Lambda(Arc::new(LambdaDef {
                params,
                signature: signature.map(|s| *s),
                body: tail_call_optimize(body),
                thunk: false,
            })),
            span,
            pos,
        ))
    }

    #[inline(never)]
    fn condition(
        &mut self,
        mut condition: Box<Raw>,
        mut then: Box<Raw>,
        otherwise: Option<Box<Raw>>,
        span: Span,
        pos: usize,
    ) -> Result<Node> {
        let mut seeking = Vec::new();
        let mut condition = self.process_boxed(&mut condition)?;
        pass_ancestry(&mut condition, &mut seeking, self.visits)?;
        let mut then = self.process_boxed(&mut then)?;
        pass_ancestry(&mut then, &mut seeking, self.visits)?;
        let otherwise = match otherwise {
            Some(mut e) => {
                let mut e = self.process_boxed(&mut e)?;
                pass_ancestry(&mut e, &mut seeking, self.visits)?;
                Some(e)
            }
            None => None,
        };
        let kind = NodeKind::Condition {
            condition,
            then,
            otherwise,
        };
        Ok(node_seeking(kind, span, pos, seeking))
    }

    #[inline(never)]
    fn transform(
        &mut self,
        mut pattern: Box<Raw>,
        mut update: Box<Raw>,
        delete: Option<Box<Raw>>,
        span: Span,
        pos: usize,
    ) -> Result<Node> {
        let pattern = self.process(&mut pattern)?;
        let update = self.process(&mut update)?;
        let delete = match delete {
            Some(mut d) => Some(self.process(&mut d)?),
            None => None,
        };
        Ok(Node::new(
            NodeKind::Transform(Arc::new(TransformDef {
                pattern,
                update,
                delete,
            })),
            span,
            pos,
        ))
    }

    #[inline(never)]
    fn block(&mut self, mut exprs: Vec<Raw>, span: Span, pos: usize) -> Result<Node> {
        let mut seeking = Vec::new();
        let mut out = Vec::new();
        self.process_each(&mut exprs, &mut out, &mut seeking)?;
        Ok(block_node(out, seeking, span, pos))
    }

    #[inline(never)]
    fn template(&mut self, parts: Vec<RawPart>, span: Span, pos: usize) -> Result<Node> {
        let mut seeking = Vec::new();
        let mut out = Vec::with_capacity(self.room(parts.len()));
        for part in parts {
            self.visits.visit()?;
            out.push(match part {
                RawPart::Text(text) => TemplatePart::Text(text),
                RawPart::Expr {
                    mut expression,
                    span,
                } => {
                    let mut expression = self.process_boxed(&mut expression)?;
                    pass_ancestry(&mut expression, &mut seeking, self.visits)?;
                    TemplatePart::Expr {
                        expression,
                        span,
                        position: 0,
                    }
                }
            });
        }
        Ok(node_seeking(
            NodeKind::Template { parts: out },
            span,
            pos,
            seeking,
        ))
    }

    /// A kind that holds no other.
    #[inline(never)]
    fn leaf(
        &mut self,
        kind: RawKind,
        span: Span,
        pos: usize,
        keep_array: bool,
        annotation: &mut Option<Box<Annotation>>,
    ) -> Result<Node> {
        Ok(match kind {
            RawKind::Placeholder => Node::new(NodeKind::Placeholder, span, pos),
            RawKind::Name { value } => {
                let mut step = Node::new(NodeKind::Name { name: value }, span, pos);
                if keep_array {
                    step.attrs_mut().keep_array = true;
                }
                step.annotation = annotation.take();
                let mut path = Node::path(vec![step]);
                if let NodeKind::Path {
                    keep_singleton_array,
                    ..
                } = &mut path.kind
                {
                    *keep_singleton_array = keep_array;
                }
                path
            }
            RawKind::Parent => {
                let slot = self.slots.len();
                self.slots.push(Slot {
                    label: format!("!{slot}"),
                    level: 1,
                    enclosing: 0,
                });
                Node::new(
                    NodeKind::Parent {
                        slot,
                        label: String::new(),
                    },
                    span,
                    pos,
                )
            }
            RawKind::Variable { value } => {
                self.names_eval |= value == "eval";
                Node::new(
                    NodeKind::Variable {
                        name: value,
                        param: Param::default(),
                    },
                    span,
                    pos,
                )
            }
            RawKind::String { value } => Node::new(NodeKind::String { value }, span, pos),
            RawKind::Number { value } => Node::new(NodeKind::Number { value }, span, pos),
            RawKind::Value { value } => match value {
                Lit::Bool(value) => Node::new(NodeKind::Bool { value }, span, pos),
                Lit::Null => Node::new(NodeKind::Null, span, pos),
            },
            RawKind::Regex { pattern, flags } => {
                Node::new(NodeKind::Regex { pattern, flags }, span, pos)
            }
            RawKind::Wildcard => Node::new(NodeKind::Wildcard, span, pos),
            RawKind::Descendant => Node::new(NodeKind::Descendant, span, pos),
            RawKind::End => {
                let err = self.error("S0207", span, pos).with("token", "(end)");
                self.fail(err)?
            }
            RawKind::Error {
                error: Some(error), ..
            } => Node::new(NodeKind::Error { error }, span, pos),
            RawKind::Error { .. } => {
                let err = self.error("S0201", span, pos);
                self.fail(err)?
            }
            _ => unreachable!("a kind that holds others"),
        })
    }

    fn pairs(
        &mut self,
        mut pairs: Vec<(Raw, Raw)>,
        mut seeking: Option<&mut Vec<SlotId>>,
    ) -> Result<Vec<(Node, Node)>> {
        let mut out = Vec::with_capacity(self.room(pairs.len()));
        for (key, value) in &mut pairs {
            let mut key = self.process(key)?;
            let mut value = self.process(value)?;
            if let Some(seeking) = seeking.as_deref_mut() {
                pass_ancestry(&mut key, seeking, self.visits)?;
                pass_ancestry(&mut value, seeking, self.visits)?;
            }
            out.push((key, value));
        }
        Ok(out)
    }

    /// `lhs.rhs`. A path of many steps, `a.b.c`, is a tree as deep as the path is long, each
    /// `.` the left operand of the next: it is processed in a loop from its first step, each
    /// step joined to the path before it, in the order a recursion would take, so that a long
    /// path takes no stack for its length, and each join checks only the steps it adds (0.40
    /// #40).
    #[inline(never)]
    fn path(&mut self, mut lhs: Box<Raw>, mut rhs: Box<Raw>, span: Span) -> Result<Node> {
        // The `.` that `lhs` nests, from the outermost: the step each adds, its span and the
        // marks set on the path it makes, which `process_marked` would set.
        let mut chain = Vec::new();
        while let RawKind::Binary { op: ".", .. } = lhs.kind {
            let RawKind::Binary {
                lhs: inner, rhs, ..
            } = std::mem::replace(&mut lhs.kind, RawKind::Placeholder)
            else {
                unreachable!("a path")
            };
            chain.push((rhs, lhs.span, lhs.keep_array, lhs.annotation.take()));
            lhs = inner;
        }
        let mut path = self.process(&mut lhs)?;
        let mut joined = Joined::default();
        let mut more = chain.len();
        for (mut step, step_span, keep_array, annotation) in chain.into_iter().rev() {
            joined.more = more;
            more -= 1;
            self.join_raw(&mut path, &mut step, step_span, &mut joined)?;
            if keep_array {
                path.attrs_mut().keep_array = true;
            }
            if let Some(a) = annotation {
                path.annotation = Some(a);
            }
        }
        joined.more = 0;
        self.join_raw(&mut path, &mut rhs, span, &mut joined)?;
        Ok(path)
    }

    /// Processes `step` and joins it to `path`, out of line: the step is in this frame, not in
    /// that of [`path`](Processor::path).
    #[inline(never)]
    fn join_raw(
        &mut self,
        path: &mut Node,
        step: &mut Raw,
        span: Span,
        joined: &mut Joined,
    ) -> Result<()> {
        let mut rest = self.process(step)?;
        self.join_path(path, &mut rest, span, joined)
    }

    /// Makes `path` the path of `path.rest`, both processed; `rest` is left a placeholder or an
    /// empty path. When `path` is the path the last join made, `joined` says what it found of
    /// its steps, which are not checked again; it is then set for the path this join makes.
    #[inline(never)]
    fn join_path(
        &mut self,
        path: &mut Node,
        rest: &mut Node,
        span: Span,
        joined: &mut Joined,
    ) -> Result<()> {
        let parent_slot = match path.kind {
            NodeKind::Parent { slot, .. } => Some(slot),
            _ => None,
        };
        // A group-by ends its path, so a path that has one is the first step of a new path,
        // as if it were in parentheses (jsonata-js#838, in 2.3.0): its steps are not carried
        // on, which would group after them, and it is evaluated for each item of the input, as
        // a block is. A `[]` among its steps keeps its own singleton arrays, not the new
        // path's. The parents it still seeks are sought by the new path.
        let grouped = matches!(path.kind, NodeKind::Path { .. }) && path.attrs().group.is_some();
        if grouped || !matches!(path.kind, NodeKind::Path { .. }) {
            // Its steps are new to the path, or it is one.
            *joined = Joined {
                more: joined.more,
                ..Joined::default()
            };
            let lstep = std::mem::replace(path, placeholder());
            *path = self.first_step(lstep, grouped)?;
        }
        let result = path;
        if let Some(slot) = parent_slot {
            result.attrs_mut().seeking_parent = vec![slot];
        }
        let steps = result.steps_mut().expect("path");
        // Room for this join's steps and one for each join to come, and no more: a compiled
        // expression keeps its paths, most of two or three steps, where a vector that grows
        // makes room for four (0.40 #44).
        match &mut rest.kind {
            NodeKind::Path { steps: more, .. } => {
                steps.reserve_exact(more.len() + joined.more);
                steps.append(more);
            }
            _ => {
                predicates_to_stages(rest);
                steps.reserve_exact(1 + joined.more);
                steps.push(std::mem::replace(rest, placeholder()));
            }
        }

        // Literal steps: strings become names; numbers, booleans and null are not allowed.
        let mut bad = None;
        for (i, step) in steps.iter_mut().enumerate().skip(joined.checked) {
            match &step.kind {
                NodeKind::String { value } => {
                    step.kind = NodeKind::Name {
                        name: value.clone(),
                    }
                }
                NodeKind::Number { value } => {
                    bad.get_or_insert((i, serde_json::Value::from(*value), step.span, step.pos));
                }
                NodeKind::Bool { value } => {
                    bad.get_or_insert((i, serde_json::Value::from(*value), step.span, step.pos));
                }
                NodeKind::Null => {
                    bad.get_or_insert((i, serde_json::Value::Null, step.span, step.pos));
                }
                _ => {}
            }
        }
        if let Some((i, value, step_span, step_pos)) = bad {
            let err = self
                .error("S0213", step_span, step_pos)
                .with("value", value);
            let replacement = self.fail(err)?;
            result.steps_mut().expect("path")[i] = replacement;
        }

        let steps = result.steps_mut().expect("path");
        let keep = joined.kept || steps[joined.checked..].iter().any(|s| s.attrs().keep_array);
        *joined = Joined {
            checked: steps.len(),
            kept: keep,
            more: joined.more,
        };
        if let Some(first) = steps.first_mut()
            && matches!(first.kind, NodeKind::Array { .. })
        {
            first.attrs_mut().cons_array = true;
        }
        if let Some(last) = steps.last_mut()
            && matches!(last.kind, NodeKind::Array { .. })
        {
            last.attrs_mut().cons_array = true;
        }
        if keep
            && let NodeKind::Path {
                keep_singleton_array,
                ..
            } = &mut result.kind
        {
            *keep_singleton_array = true;
        }
        self.resolve_ancestry(result)?;
        result.span = result.span.to(span);
        Ok(())
    }

    /// The path `lstep` starts, when it is not one whose steps a path goes on with.
    fn first_step(&mut self, lstep: Node, grouped: bool) -> Result<Node> {
        Ok(if grouped {
            let mut lstep = lstep;
            // As a block's, which takes it from an array constructor that starts its path.
            let cons_array = lstep
                .steps_mut()
                .is_some_and(|s| s.first().is_some_and(|f| f.attrs().cons_array));
            let attrs = lstep.attrs_mut();
            attrs.keep_array = false;
            attrs.cons_array = cons_array;
            let mut seeking = Vec::new();
            pass_ancestry(&mut lstep, &mut seeking, self.visits)?;
            let mut path = Node::path(vec![lstep]);
            path.seek(seeking);
            path
        } else {
            Node::path(vec![lstep])
        })
    }

    /// `lhs[rhs]`
    #[inline(never)]
    fn filter(
        &mut self,
        mut lhs: Box<Raw>,
        mut rhs: Box<Raw>,
        span: Span,
        pos: usize,
    ) -> Result<Node> {
        let mut result = self.process(&mut lhs)?;
        let in_path = matches!(result.kind, NodeKind::Path { .. });
        let has_group = last_step(&mut result).attrs().group.is_some();
        if has_group {
            let err = self.error("S0209", span, pos);
            return self.fail(err);
        }
        let predicate = self.process_boxed(&mut rhs)?;
        self.add_filter(&mut result, predicate, in_path, span, pos)?;
        Ok(result)
    }

    /// `result[predicate]`, both processed.
    #[inline(never)]
    fn add_filter(
        &mut self,
        result: &mut Node,
        mut predicate: Box<Node>,
        in_path: bool,
        span: Span,
        pos: usize,
    ) -> Result<()> {
        let stage_span = Span::new(pos.saturating_sub(1), span.end);
        {
            let step = last_step(result);
            // A bare `%` is the step's parent, as `(%)` is: jsonata-js reads only the slots
            // the predicate passes up, so it leaves that one unresolved (compatibility.md).
            let mut seeking = Vec::new();
            pass_ancestry(&mut predicate, &mut seeking, self.visits)?;
            for &slot in &seeking {
                if self.slots[slot].level == 1 {
                    self.seek_parent(step, slot)?;
                } else {
                    self.slots[slot].level -= 1;
                }
            }
            let stage = Stage::Filter {
                constant: is_constant(&predicate),
                expr: predicate,
                span: stage_span,
            };
            let attrs = step.attrs_mut();
            attrs.seeking_parent.append(&mut seeking);
            if in_path {
                attrs.stages.push(stage);
            } else {
                attrs.predicate.push(stage);
            }
            step.span = step.span.to(span);
        }
        result.span = result.span.to(span);
        Ok(())
    }

    /// `lhs@$var`
    #[inline(never)]
    fn focus(
        &mut self,
        mut lhs: Box<Raw>,
        rhs: Box<Raw>,
        span: Span,
        pos: usize,
        keep: bool,
    ) -> Result<Node> {
        let mut result = self.process(&mut lhs)?;
        let var = variable_name(&rhs);
        let (has_predicates, is_sort) = {
            let step = last_step(&mut result);
            (
                !step.attrs().stages.is_empty() || !step.attrs().predicate.is_empty(),
                matches!(step.kind, NodeKind::Sort { .. }),
            )
        };
        if has_predicates {
            let err = self.error("S0215", span, pos);
            return self.fail(err);
        }
        if is_sort {
            let err = self.error("S0216", span, pos);
            return self.fail(err);
        }
        let attrs = last_step(&mut result).attrs_mut();
        if keep {
            attrs.keep_array = true;
        }
        // `@$` names no variable, and binds none.
        attrs.focus = (!var.is_empty()).then_some(var);
        attrs.tuple = true;
        result.span = result.span.to(span);
        Ok(result)
    }

    /// `lhs#$var`
    #[inline(never)]
    fn index(&mut self, mut lhs: Box<Raw>, rhs: Box<Raw>, span: Span, pos: usize) -> Result<Node> {
        let mut result = self.process(&mut lhs)?;
        let var = variable_name(&rhs);
        if !matches!(result.kind, NodeKind::Path { .. }) {
            predicates_to_stages(&mut result);
            result = Node::path(vec![result]);
        }
        let attrs = last_step(&mut result).attrs_mut();
        if attrs.stages.is_empty() {
            attrs.index = Some(var);
        } else {
            attrs.stages.push(Stage::Index {
                var,
                span: Span::new(pos.saturating_sub(1), span.end),
            });
        }
        attrs.tuple = true;
        result.span = result.span.to(span);
        Ok(result)
    }

    /// Walks back from `node` to find the step that a parent operator refers to.
    fn seek_parent(&mut self, node: &mut Node, slot: SlotId) -> Result<()> {
        self.visits.visit()?;
        if crate::stack::exhausted() {
            return Err(self.too_deep(node.span, node.pos));
        }
        crate::stack::grow(|| self.seek_parent_inner(node, slot))
    }

    fn seek_parent_inner(&mut self, node: &mut Node, slot: SlotId) -> Result<()> {
        match &mut node.kind {
            NodeKind::Name { .. } | NodeKind::Wildcard => {
                self.slots[slot].level -= 1;
                if self.slots[slot].level == 0 {
                    if let Some(existing) = node.attrs().ancestor {
                        // Reuse the label of the ancestor already bound here.
                        let label = self.slots[existing].label.clone();
                        self.slots[slot].label = label;
                    }
                    let attrs = node.attrs_mut();
                    attrs.ancestor = Some(slot);
                    attrs.tuple = true;
                }
            }
            NodeKind::Parent { .. } => self.slots[slot].level += 1,
            NodeKind::Block { exprs, .. } => {
                if let Some(last) = exprs.last_mut() {
                    self.seek_parent(last, slot)?;
                    node.attrs_mut().tuple = true;
                }
            }
            NodeKind::Path { .. } => {
                node.attrs_mut().tuple = true;
                let NodeKind::Path { steps, .. } = &mut node.kind else {
                    unreachable!("a path")
                };
                let mut index = steps.len() as isize - 1;
                self.seek_parent(&mut steps[index as usize], slot)?;
                index -= 1;
                while self.slots[slot].level > 0 && index >= 0 {
                    self.seek_parent(&mut steps[index as usize], slot)?;
                    index -= 1;
                }
            }
            _ => {
                let err = self
                    .error("S0217", node.span, node.pos)
                    .with("token", node.type_name());
                self.report(err)?;
            }
        }
        Ok(())
    }

    /// Resolves the parent operators sought by the last step of `path` against earlier steps.
    fn resolve_ancestry(&mut self, path: &mut Node) -> Result<()> {
        let NodeKind::Path { steps, .. } = &mut path.kind else {
            return Ok(());
        };
        let Some(last) = steps.last_mut() else {
            return Ok(());
        };
        let mut sought = Vec::new();
        pass_ancestry(last, &mut sought, self.visits)?;
        // The slots no step binds, which the path seeks in turn, are left in the list.
        let mut unbound = 0;
        for at in 0..sought.len() {
            let slot = sought[at];
            let mut index = steps.len() as isize - 2;
            while self.slots[slot].level > 0 {
                if index < 0 {
                    sought[unbound] = slot;
                    unbound += 1;
                    break;
                }
                let mut i = index as usize;
                index -= 1;
                // Multiple contiguous steps that bind the focus are skipped together.
                while index >= 0
                    && steps[i].attrs().focus.is_some()
                    && steps[index as usize].attrs().focus.is_some()
                {
                    self.visits.visit()?;
                    i = index as usize;
                    index -= 1;
                }
                self.seek_parent(&mut steps[i], slot)?;
            }
        }
        sought.truncate(unbound);
        if !sought.is_empty() {
            pass_all(&mut sought, &mut path.attrs_mut().seeking_parent);
        }
        Ok(())
    }
}

/// What the joins of a path have found of its steps (see [`Processor::path`]).
#[derive(Default)]
struct Joined {
    /// Its first steps that are checked: no literal is left among them.
    checked: usize,
    /// Whether one of them keeps singleton arrays (`[]`).
    kept: bool,
    /// The joins to come after the one under way, each of a step or more.
    more: usize,
}

/// The node of `kind`, seeking the parents in `seeking`. Out of line, as the other functions
/// that build a node from its processed parts, so that the node is not in the frame of the
/// recursive function that calls it (see [`Processor::process_inner`]).
#[inline(never)]
fn node_seeking(kind: NodeKind, span: Span, pos: usize, seeking: Vec<SlotId>) -> Node {
    let mut node = Node::new(kind, span, pos);
    node.seek(seeking);
    node
}

/// A block of `exprs`: it constructs an array when one of them does, or a path that one of
/// them starts.
#[inline(never)]
fn block_node(exprs: Vec<Node>, seeking: Vec<SlotId>, span: Span, pos: usize) -> Node {
    let cons_array = exprs.iter().any(|part| {
        part.attrs().cons_array
            || match &part.kind {
                NodeKind::Path { steps, .. } => steps.first().is_some_and(|s| s.attrs().cons_array),
                _ => false,
            }
    });
    let mut node = node_seeking(NodeKind::Block { exprs, frame: true }, span, pos, seeking);
    if cons_array {
        node.attrs_mut().cons_array = true;
    }
    node
}

/// The node of a binary operator, its operands processed (see [`Processor::binary`]).
fn binary_node(
    op: &'static str,
    mut lhs: Box<Node>,
    mut rhs: Box<Node>,
    span: Span,
    pos: usize,
    visits: &mut Visits<'_>,
) -> Result<Node> {
    let mut seeking = Vec::new();
    Ok(match op {
        ":=" => {
            pass_ancestry(&mut rhs, &mut seeking, visits)?;
            let mut node = Node::new(NodeKind::Bind { lhs, rhs }, span, pos);
            node.seek(seeking);
            node
        }
        "??" | "?:" => {
            let op = if op == "??" {
                FallbackOp::Coalesce
            } else {
                FallbackOp::Default
            };
            pass_ancestry(&mut lhs, &mut seeking, visits)?;
            pass_ancestry(&mut rhs, &mut seeking, visits)?;
            let mut node = Node::new(NodeKind::Fallback { op, lhs, rhs }, span, pos);
            node.seek(seeking);
            node
        }
        "~>" => {
            let keep = lhs.attrs().keep_array || rhs.attrs().keep_array;
            let mut node = Node::new(NodeKind::Apply { lhs, rhs }, span, pos);
            if keep {
                node.attrs_mut().keep_array = true;
            }
            node
        }
        _ => {
            let op = BinaryOp::from_symbol(op).expect("binary operator");
            pass_ancestry(&mut lhs, &mut seeking, visits)?;
            pass_ancestry(&mut rhs, &mut seeking, visits)?;
            let mut node = Node::new(NodeKind::Binary { op, lhs, rhs }, span, pos);
            node.seek(seeking);
            node
        }
    })
}

/// Passes the ancestor slots that `value` seeks up to its parent node, which has those of its
/// parts before in `seeking` (`pushAncestry`), each a visit. The parent takes the list: while
/// each node around those that seek them had a copy, 120,000 `%` in 900 arrays, 241 KB of text,
/// made a tree of 884 MB (0.41 #11).
fn pass_ancestry(
    value: &mut Node,
    seeking: &mut Vec<SlotId>,
    visits: &mut Visits<'_>,
) -> Result<()> {
    if let Some(attrs) = value.held_attrs_mut() {
        visits.add(attrs.seeking_parent.len())?;
        pass_all(&mut attrs.seeking_parent, seeking);
    }
    if let NodeKind::Parent { slot, .. } = value.kind {
        seeking.push(slot);
    }
    Ok(())
}

/// Moves the slots of `from` to the end of `to`, into the longer of the two lists, so that no
/// level around many makes a list for them again; `from` is left without one.
fn pass_all(from: &mut Vec<SlotId>, to: &mut Vec<SlotId>) {
    let mut from = std::mem::take(from);
    if to.len() < from.len() {
        from.splice(..0, to.drain(..));
        *to = from;
    } else {
        to.append(&mut from);
    }
}

/// Whether a predicate gives the same value for every item it is tested against: it is built
/// from literals, variables, negations, binary operators, array constructors and parentheses
/// alone, so it reads no context (`$` is the item) and calls no function.
fn is_constant(node: &Node) -> bool {
    constant_from(node, true)
}

/// Whether a predicate is built as [`is_constant`] says, with `variables` or without them. A
/// variable holds one value for every item of a sequence but a tuple stream, which binds the
/// variables of `#` and `@` for each item: `filter` tests those items one by one unless the
/// predicate reads no variable. One too deep for the stack left, on WebAssembly, is not told so: it
/// is evaluated for each item, to the same end.
pub(crate) fn constant_from(node: &Node, variables: bool) -> bool {
    let attrs = node.attrs();
    if !attrs.stages.is_empty()
        || !attrs.predicate.is_empty()
        || attrs.group.is_some()
        || crate::stack::exhausted()
    {
        return false;
    }
    match &node.kind {
        NodeKind::Number { .. } | NodeKind::String { .. } | NodeKind::Bool { .. } => true,
        NodeKind::Null => true,
        NodeKind::Variable { name, .. } => variables && !name.is_empty(),
        NodeKind::Negate { expr } => crate::stack::grow(|| constant_from(expr, variables)),
        NodeKind::Binary { lhs, rhs, .. } => {
            crate::stack::grow(|| constant_from(lhs, variables) && constant_from(rhs, variables))
        }
        NodeKind::Array { items } | NodeKind::Block { exprs: items, .. } => items
            .iter()
            .all(|i| crate::stack::grow(|| constant_from(i, variables))),
        _ => false,
    }
}

/// The predicates of an expression that becomes a path's step are the step's stages.
fn predicates_to_stages(node: &mut Node) {
    if let Some(attrs) = node.held_attrs_mut()
        && !attrs.predicate.is_empty()
    {
        attrs.stages = std::mem::take(&mut attrs.predicate);
    }
}

fn last_step(node: &mut Node) -> &mut Node {
    if matches!(node.kind, NodeKind::Path { .. }) {
        node.steps_mut()
            .and_then(|s| s.last_mut())
            .expect("non-empty path")
    } else {
        node
    }
}

fn variable_name(raw: &Raw) -> String {
    match &raw.kind {
        RawKind::Variable { value } => value.clone(),
        _ => String::new(),
    }
}

/// Wraps function calls in tail position in a thunk, so the trampoline in the evaluator can
/// run tail-recursive functions without growing the stack.
///
/// The trampoline makes the call alone, so an expression whose result is processed further, by
/// a predicate, a group-by or `[]`, is left as it is, and so is every call inside it, as in
/// jsonata-js since 2.3.1 (pull request #885; 2.3.0 left out a call with a predicate only). So is
/// one too deep for the stack left, on WebAssembly.
fn tail_call_optimize(expr: Node) -> Node {
    if crate::stack::exhausted() {
        return expr;
    }
    // A chain of conditions in a lambda's body recurses hundreds of times, with nodes by value.
    crate::stack::grow(|| tail_call_optimize_inner(expr))
}

fn tail_call_optimize_inner(mut expr: Node) -> Node {
    let attrs = expr.attrs();
    if !attrs.predicate.is_empty() || attrs.group.is_some() || attrs.keep_array {
        return expr;
    }
    match &mut expr.kind {
        NodeKind::Function { .. } => {
            let (span, pos) = (expr.span, expr.pos);
            Node::new(
                NodeKind::Lambda(Arc::new(LambdaDef {
                    params: Vec::new(),
                    signature: None,
                    body: expr,
                    thunk: true,
                })),
                span,
                pos,
            )
        }
        NodeKind::Condition {
            then, otherwise, ..
        } => {
            let t = std::mem::replace(then.as_mut(), placeholder());
            **then = tail_call_optimize(t);
            if let Some(e) = otherwise {
                let inner = std::mem::replace(e.as_mut(), placeholder());
                **e = tail_call_optimize(inner);
            }
            expr
        }
        NodeKind::Fallback { rhs, .. } => {
            let inner = std::mem::replace(rhs.as_mut(), placeholder());
            **rhs = tail_call_optimize(inner);
            expr
        }
        NodeKind::Block { exprs, .. } => {
            if let Some(last) = exprs.pop() {
                exprs.push(tail_call_optimize(last));
            }
            expr
        }
        _ => expr,
    }
}

/// The parameters of a lambda, for [`place_params`] to find a name among them.
struct Params<'a> {
    /// The address of its [`LambdaDef`].
    lambda: usize,
    names: &'a [String],
    /// The index of each name, when they are more than [`Params::FEW`]: a lambda of 40,000 whose
    /// body read as many variables compared each with all (0.40 #71).
    indexes: HashMap<&'a str, usize, foldhash::fast::RandomState>,
    /// Whether two have one name, of which a partial application may give the value of either
    /// ([`crate::eval`]'s `param_of_partial`): none is placed.
    repeated: bool,
}

impl<'a> Params<'a> {
    /// The most parameters a name is compared with one by one.
    const FEW: usize = 8;

    fn new(lambda: usize, names: &'a [String], visits: &mut Visits<'_>) -> Result<Self> {
        let mut indexes = HashMap::default();
        let repeated = if names.len() > Params::FEW {
            visits.add(names.len())?;
            indexes.extend(names.iter().enumerate().map(|(i, name)| (&**name, i)));
            indexes.len() < names.len()
        } else {
            let mut each = names.iter().enumerate();
            each.any(|(i, name)| names[..i].contains(name))
        };
        Ok(Params {
            lambda,
            names,
            indexes,
            repeated,
        })
    }

    /// Where a variable `name` of the body finds its value: a parameter, or none of them.
    fn place(&self, name: &str) -> Option<Param> {
        if self.repeated {
            return None;
        }
        let index = if self.names.len() > Params::FEW {
            self.indexes.get(name).copied()
        } else {
            self.names.iter().position(|p| p == name)
        };
        let index = match index {
            Some(i) => u32::try_from(i).ok().filter(|&i| i != Param::NONE)?,
            None => Param::NONE,
        };
        Some(Param {
            lambda: self.lambda,
            index,
        })
    }
}

/// Gives each variable read in a lambda's body, outside any lambda or block with a frame of its
/// own, the place of the parameter it reads ([`Param`]). `lambda` is the innermost lambda around
/// `node`, if any. Runs once the blocks' frames are known, while the definitions are unique.
fn place_params(
    node: &mut Node,
    lambda: Option<&Params<'_>>,
    visits: &mut Visits<'_>,
) -> Result<()> {
    visits.visit()?;
    let mut placed = Ok(());
    match &mut node.kind {
        NodeKind::Lambda(def) => {
            let address = Arc::as_ptr(def) as usize;
            if let Some(def) = Arc::get_mut(def) {
                let LambdaDef { params, body, .. } = def;
                let params = Params::new(address, params, visits)?;
                walk_on(&mut placed, || place_params(body, Some(&params), visits));
            }
        }
        NodeKind::Variable { name, param } => {
            if let Some(lambda) = lambda
                && !name.is_empty()
                && let Some(place) = lambda.place(name)
            {
                *param = place;
            }
        }
        // Its expressions read the block's frame first.
        NodeKind::Block { frame: true, .. } => node.for_each_kind_child_mut(&mut |c| {
            walk_on(&mut placed, || place_params(c, None, visits));
        }),
        _ => node.for_each_kind_child_mut(&mut |c| {
            walk_on(&mut placed, || place_params(c, lambda, visits));
        }),
    }
    node.for_each_attr_child_mut(&mut |c| {
        walk_on(&mut placed, || place_params(c, lambda, visits));
    });
    placed
}

/// Decides whether a block needs a frame of its own: when one of its expressions may bind a
/// variable in the frame it is evaluated in. An inner block gets a frame of its own if it needs
/// one, and a lambda binds in the frame of its call, so the expressions of neither are looked
/// into; their stages and group are, as they are evaluated in the frame around them
/// (`($x := 1; ((1)[$x := 2]); $x)` is 1, as in jsonata-js).
///
/// `$eval` binds in the frame of its caller, as in jsonata-js, so when `eval` is set (the
/// expression names `$eval`, or was parsed by it) a block whose expressions call a function
/// keeps its frame too: the function called may be `$eval` under another name. So does one too
/// deep for the stack left, on WebAssembly.
fn mark_frame(node: &mut Node, eval: bool, visits: &mut Visits<'_>) -> Result<()> {
    fn binds(node: &Node, eval: bool, visits: &mut Visits<'_>) -> Result<bool> {
        visits.visit()?;
        if crate::stack::exhausted() {
            return Ok(true);
        }
        let mut found = Ok(false);
        let mut visit = |c| {
            if matches!(found, Ok(false)) {
                found = crate::stack::grow(|| binds(c, eval, visits));
            }
        };
        match &node.kind {
            NodeKind::Bind { .. } => return Ok(true),
            NodeKind::Function { .. } | NodeKind::Apply { .. } if eval => return Ok(true),
            // The trampoline evaluates a tail call's procedure and arguments in the frame the
            // thunk was made in, so its body is looked into as if the call were in place.
            NodeKind::Lambda(def) if def.thunk => node.for_each_child(&mut visit),
            NodeKind::Block { .. } | NodeKind::Lambda(_) => node.for_each_attr_child(&mut visit),
            _ => node.for_each_child(&mut visit),
        }
        found
    }
    if let NodeKind::Block { exprs, frame } = &mut node.kind {
        *frame = false;
        for expr in exprs {
            if binds(expr, eval, visits)? {
                *frame = true;
                break;
            }
        }
    }
    Ok(())
}

fn placeholder() -> Node {
    Node::new(NodeKind::Null, Span::default(), 0)
}
