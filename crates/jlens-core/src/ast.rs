//! The processed abstract syntax tree that the evaluator walks.
//!
//! The shape follows the output of `processAST` in jsonata-js (`src/parser.js`, MIT):
//! `.` chains become [`NodeKind::Path`] nodes with a list of steps, predicates become
//! [`Stage`]s, and so on. Unlike the reference implementation, every node is typed, carries a
//! byte [`Span`] covering its whole source text, and has a stable [`NodeId`].

use std::fmt;
use std::sync::Arc;

use serde::Serialize;

use crate::annotation::Annotation;
use crate::error::{Diagnostic, Error, Result, Severity};
use crate::lexer::Mark;
use crate::signature::Signature;

/// A byte range in the expression source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, serde::Deserialize)]
pub struct Span {
    /// Offset of the first byte.
    pub start: usize,
    /// Offset one past the last byte.
    pub end: usize,
}

impl Span {
    /// Creates a span.
    pub const fn new(start: usize, end: usize) -> Self {
        Span { start, end }
    }

    /// The smallest span covering both spans.
    pub fn to(self, other: Span) -> Span {
        Span::new(self.start.min(other.start), self.end.max(other.end))
    }

    /// Whether `offset` lies within the span (the end is inclusive, which suits cursors).
    pub fn contains(self, offset: usize) -> bool {
        self.start <= offset && offset <= self.end
    }
}

// The clone and the drop of a node follow the nodes it holds by recursion, as deep as the tree,
// which the parser caps at 1,000 levels: deeper than a small thread's stack holds (a thread of
// 128 KiB cloned 100 levels and dropped 500, 0.40 #9). Each node clones and drops the nodes it
// holds, in its kind and its stages, on a stack `grow` makes room on; a leaf, most nodes, drops
// where it is. With `Raw`'s, these drops make compiling about 6% slower (0.40 #9).
impl Clone for Node {
    fn clone(&self) -> Self {
        crate::stack::grow(|| Node {
            id: self.id,
            kind: self.kind.clone(),
            span: self.span,
            pos: self.pos,
            position: self.position,
            attrs: self.attrs.clone(),
            annotation: self.annotation.clone(),
            untraced: self.untraced,
        })
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let leaf = matches!(
            self.kind,
            NodeKind::Name { .. }
                | NodeKind::Variable { .. }
                | NodeKind::String { .. }
                | NodeKind::Number { .. }
                | NodeKind::Bool { .. }
                | NodeKind::Null
                | NodeKind::Regex { .. }
                | NodeKind::Wildcard
                | NodeKind::Descendant
                | NodeKind::Parent { .. }
                | NodeKind::Placeholder
        ) && self.held_attrs().is_none_or(|attrs| {
            attrs.stages.is_empty() && attrs.predicate.is_empty() && attrs.group.is_none()
        });
        if !leaf {
            let held = (
                std::mem::replace(&mut self.kind, NodeKind::Placeholder),
                self.attrs.take(),
            );
            crate::stack::drop_held(held);
        }
    }
}

/// Identifier of a node, unique within one [`Ast`] (assigned in pre-order).
pub type NodeId = u32;

/// Index of an ancestor slot in [`Ast::slots`], used by the parent operator `%`.
pub type SlotId = usize;

/// A parsed and processed JSONata expression.
#[derive(Debug, Clone, Serialize)]
pub struct Ast {
    /// The root node.
    pub root: Node,
    /// Ancestor slots created for parent operators (`%`). Nodes refer to them by index.
    pub slots: Vec<Slot>,
    /// Problems found while parsing. Strict parsing only reports warnings here; recovering
    /// parsing also reports the syntax errors it recovered from.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
    /// The source text.
    #[serde(skip)]
    pub source: String,
    /// The source's comments, and its literals whose white space is their own, in order.
    #[serde(skip)]
    pub(crate) marks: Vec<Mark>,
}

impl Ast {
    /// Whether any diagnostic is an error (only possible with recovering parsing).
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    /// The label of an ancestor slot.
    pub fn slot_label(&self, slot: SlotId) -> &str {
        &self.slots[slot].label
    }
}

/// An ancestor slot: the binding through which `%` reaches a parent value.
#[derive(Debug, Clone, Serialize)]
pub struct Slot {
    /// The variable name under which the ancestor is bound in the tuple stream (`!0`, `!1`, …).
    pub label: String,
    #[serde(skip)]
    pub(crate) level: i32,
    #[serde(skip)]
    pub(crate) enclosing: usize,
}

impl Slot {
    /// How many steps out of the expression the ancestor is bound, for an expression parsed by
    /// [`crate::parse_recover_as_body`]: 1 for the input of the innermost step the expression
    /// is the body of, 2 for the step before it, and so on. 0 when a step of the expression
    /// binds it.
    pub fn enclosing(&self) -> usize {
        self.enclosing
    }
}

/// A node of the processed syntax tree.
///
/// A compiled expression keeps its tree, and an evaluation that finds it out of the processor's
/// caches pays for each line of it that it reads (0.40 #44), so a node holds what every node
/// has, and what few have, its [attributes](Node::attrs), lies apart.
///
/// Its `Debug` shows its JSON, the form that `jlens ast` prints.
pub struct Node {
    /// What kind of node this is.
    pub kind: NodeKind,
    /// The attributes, for a node that has any ([`Node::attrs`]).
    attrs: Option<Box<Held>>,
    /// Audit annotation attached through a `/** ... */` comment.
    pub annotation: Option<Box<Annotation>>,
    /// Byte range of the whole expression this node represents.
    pub span: Span,
    /// Byte offset just after the node's main token (operator or name). Errors raised for this
    /// node report this point, matching jsonata-js positions.
    pub pos: usize,
    /// The same point as `pos`, as a UTF-16 offset: the `position` reported by errors.
    pub position: usize,
    /// Unique identifier within the tree.
    pub id: NodeId,
    /// The node is not of the expression evaluated but of a text it evaluates (`$eval`'s) or of
    /// the composition `~>` builds: a tracer is told nothing of it, since its span and its id
    /// would be read in the expression's source (0.39 #19).
    pub(crate) untraced: bool,
}

/// The JSON form of a [`Node`]: its kind and attributes flattened into it, without `pos` and
/// `position`.
#[derive(Serialize)]
struct NodeJson<'n> {
    id: NodeId,
    #[serde(flatten)]
    kind: &'n NodeKind,
    span: Span,
    #[serde(flatten)]
    attrs: &'n Attrs,
    #[serde(skip_serializing_if = "Option::is_none")]
    annotation: &'n Option<Box<Annotation>>,
}

// The serialization of a node follows the nodes it holds by recursion, as its clone does: each
// node serializes on a stack `grow` makes room on. On WebAssembly, whose stack cannot grow, it fails
// when little is left (0.41 #13).
impl Serialize for Node {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Node {
            id,
            kind,
            span,
            pos: _,
            position: _,
            attrs: _,
            annotation,
            untraced: _,
        } = self;
        crate::stack::serialized()?;
        crate::stack::grow(|| {
            NodeJson {
                id: *id,
                kind,
                span: *span,
                attrs: self.attrs(),
                annotation,
            }
            .serialize(serializer)
        })
    }
}

// Through its serialization, as a derived one would recurse as a derived clone would (0.41 #21).
impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Node")
            .field(&crate::json::ShownTree(self))
            .finish_non_exhaustive()
    }
}

/// The kinds of nodes.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum NodeKind {
    /// A location path: a sequence of steps joined by `.`.
    Path {
        /// The steps, evaluated left to right.
        steps: Vec<Node>,
        /// Whether any step used the `[]` modifier.
        #[serde(skip_serializing_if = "is_false")]
        keep_singleton_array: bool,
    },
    /// A binary operator.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// Left operand.
        lhs: Box<Node>,
        /// Right operand.
        rhs: Box<Node>,
    },
    /// Numeric negation (`-x`).
    Negate {
        /// The operand.
        expr: Box<Node>,
    },
    /// Array constructor (`[a, b, 1..3]`).
    Array {
        /// The items.
        items: Vec<Node>,
    },
    /// Object constructor (`{"key": value}`).
    Object {
        /// Key/value expression pairs.
        pairs: Vec<(Node, Node)>,
    },
    /// A field name.
    Name {
        /// The field name.
        name: String,
    },
    /// A variable reference (`$name`, `$` for the context, `$$` for the root).
    Variable {
        /// The name without the leading `$`.
        name: String,
        /// Where a call of the lambda the variable is read in holds it, set when the expression
        /// is processed: the evaluator's, and no part of the tree's JSON.
        #[serde(skip)]
        param: Param,
    },
    /// A string literal.
    String {
        /// The value.
        value: String,
    },
    /// A number literal.
    Number {
        /// The value.
        value: f64,
    },
    /// `true` or `false`.
    Bool {
        /// The value.
        value: bool,
    },
    /// `null`.
    Null,
    /// A regular expression literal (`/pattern/flags`).
    Regex {
        /// The pattern source.
        pattern: String,
        /// Flags (`i`, `m`, `u`, `v`).
        flags: String,
    },
    /// `*`: all fields of the context object.
    Wildcard,
    /// `**`: all descendants.
    Descendant,
    /// `%`: the parent of the context.
    Parent {
        /// The ancestor slot this operator reads.
        slot: SlotId,
        /// The variable under which the ancestor is bound (the slot's final label).
        label: String,
    },
    /// `cond ? then : else`.
    Condition {
        /// The condition.
        condition: Box<Node>,
        /// Evaluated when the condition is truthy.
        then: Box<Node>,
        /// Evaluated otherwise.
        #[serde(rename = "else", skip_serializing_if = "Option::is_none")]
        otherwise: Option<Box<Node>>,
    },
    /// `lhs ?: rhs` and `lhs ?? rhs`: the value of `lhs` when it is true as a Boolean (`?:`) or
    /// exists (`??`), else the value of `rhs`. `lhs` is evaluated once.
    Fallback {
        /// The operator.
        op: FallbackOp,
        /// The value, kept if it passes the test.
        lhs: Box<Node>,
        /// The fallback, evaluated when the value does not pass the test.
        rhs: Box<Node>,
    },
    /// `(e1; e2; ...)`.
    Block {
        /// The expressions, evaluated in order.
        exprs: Vec<Node>,
        /// The block is evaluated in a frame of its own, for the variables its expressions may
        /// bind. Set by post-processing; a block that binds none shares its enclosing frame.
        #[serde(skip)]
        frame: bool,
    },
    /// `$var := value`.
    Bind {
        /// The variable being bound.
        lhs: Box<Node>,
        /// The value.
        rhs: Box<Node>,
    },
    /// `value ~> $function`.
    Apply {
        /// The value (or function) on the left.
        lhs: Box<Node>,
        /// The function on the right.
        rhs: Box<Node>,
    },
    /// A function call.
    Function {
        /// The function being called.
        procedure: Box<Node>,
        /// The arguments.
        args: Vec<Node>,
    },
    /// A partial application (some arguments are `?`).
    Partial {
        /// The function being applied.
        procedure: Box<Node>,
        /// The arguments, with [`NodeKind::Placeholder`] for the missing ones.
        args: Vec<Node>,
    },
    /// The `?` placeholder in a partial application.
    Placeholder,
    /// A function definition, or a thunk created for tail-call optimisation.
    ///
    /// The definition is shared (`Arc`) so that function values created at run time can keep
    /// their body alive independently of the tree.
    Lambda(Arc<LambdaDef>),
    /// `| pattern | update [, delete] |`, shared like [`NodeKind::Lambda`].
    Transform(Arc<TransformDef>),
    /// An order-by step (`^(...)`), only found inside a path.
    Sort {
        /// The sort keys.
        terms: Vec<SortTerm>,
    },
    /// A template string (`«text {expr} text»` or `<<text {expr} text>>`).
    Template {
        /// The literal text and the embedded expressions, in order.
        parts: Vec<TemplatePart>,
    },
    /// A syntax error that the recovering parser replaced with this node.
    Error {
        /// The error.
        error: Box<Error>,
    },
}

/// A part of a template string.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum TemplatePart {
    /// Literal text, its escapes decoded.
    Text(String),
    /// An embedded expression (`{expr}`), its value cast to a string as `&` does.
    Expr {
        /// The expression.
        expression: Box<Node>,
        /// Byte range of the braces and the expression between them.
        span: Span,
        /// The UTF-16 offset just after the `{`: the `position` of an error that casting the
        /// value raises, as in jsonata-js.
        #[serde(skip)]
        position: usize,
    },
}

/// A function definition.
#[derive(Debug, Clone, Serialize)]
pub struct LambdaDef {
    /// Parameter names, without the leading `$`.
    pub params: Vec<String>,
    /// The optional signature (`<n-n:n>`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<Signature>,
    /// The body.
    pub body: Node,
    /// Whether this lambda is a tail-call thunk rather than a user-written function.
    #[serde(skip_serializing_if = "is_false")]
    pub thunk: bool,
}

/// A transform expression (`| pattern | update [, delete] |`).
#[derive(Debug, Clone, Serialize)]
pub struct TransformDef {
    /// Selects the objects to modify.
    pub pattern: Node,
    /// The object merged into each match.
    pub update: Node,
    /// Field names to remove.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete: Option<Node>,
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BinaryOp {
    /// `+`
    #[serde(rename = "+")]
    Add,
    /// `-`
    #[serde(rename = "-")]
    Sub,
    /// `*`
    #[serde(rename = "*")]
    Mul,
    /// `/`
    #[serde(rename = "/")]
    Div,
    /// `%`
    #[serde(rename = "%")]
    Mod,
    /// `=`
    #[serde(rename = "=")]
    Eq,
    /// `!=`
    #[serde(rename = "!=")]
    Ne,
    /// `<`
    #[serde(rename = "<")]
    Lt,
    /// `<=`
    #[serde(rename = "<=")]
    Le,
    /// `>`
    #[serde(rename = ">")]
    Gt,
    /// `>=`
    #[serde(rename = ">=")]
    Ge,
    /// `&` (string concatenation)
    #[serde(rename = "&")]
    Concat,
    /// `and`
    #[serde(rename = "and")]
    And,
    /// `or`
    #[serde(rename = "or")]
    Or,
    /// `in`
    #[serde(rename = "in")]
    In,
    /// `..` (range, inside array constructors)
    #[serde(rename = "..")]
    Range,
}

impl BinaryOp {
    pub(crate) fn from_symbol(symbol: &str) -> Option<Self> {
        Some(match symbol {
            "+" => BinaryOp::Add,
            "-" => BinaryOp::Sub,
            "*" => BinaryOp::Mul,
            "/" => BinaryOp::Div,
            "%" => BinaryOp::Mod,
            "=" => BinaryOp::Eq,
            "!=" => BinaryOp::Ne,
            "<" => BinaryOp::Lt,
            "<=" => BinaryOp::Le,
            ">" => BinaryOp::Gt,
            ">=" => BinaryOp::Ge,
            "&" => BinaryOp::Concat,
            "and" => BinaryOp::And,
            "or" => BinaryOp::Or,
            "in" => BinaryOp::In,
            ".." => BinaryOp::Range,
            _ => return None,
        })
    }

    /// The operator as written in source.
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Mod => "%",
            BinaryOp::Eq => "=",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::Concat => "&",
            BinaryOp::And => "and",
            BinaryOp::Or => "or",
            BinaryOp::In => "in",
            BinaryOp::Range => "..",
        }
    }
}

/// The operators of [`NodeKind::Fallback`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FallbackOp {
    /// `?:`: keep the value when it is true as a Boolean.
    #[serde(rename = "?:")]
    Default,
    /// `??`: keep the value when it exists.
    #[serde(rename = "??")]
    Coalesce,
}

impl FallbackOp {
    /// The operator as written in source.
    pub fn symbol(self) -> &'static str {
        match self {
            FallbackOp::Default => "?:",
            FallbackOp::Coalesce => "??",
        }
    }
}

/// Attributes that `processAST` attaches to steps and other nodes.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attrs {
    /// The `[]` modifier: keep singleton results as arrays.
    #[serde(skip_serializing_if = "is_false")]
    pub keep_array: bool,
    /// An array constructor whose result must not be flattened into the path.
    #[serde(skip_serializing_if = "is_false")]
    pub cons_array: bool,
    /// The step is evaluated as a tuple stream (it binds `@`, `#` or ancestors).
    #[serde(skip_serializing_if = "is_false")]
    pub tuple: bool,
    /// Context variable bound with `@$var`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    /// Position variable bound with `#$var`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// Filters and index bindings applied to each item of a path step.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<Stage>,
    /// Filters applied to the whole result of a non-path expression.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub predicate: Vec<Stage>,
    /// Group-by object constructor (`expr{key: value}`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<Box<Group>>,
    /// Ancestor slot this step binds for a `%` further along.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ancestor: Option<SlotId>,
    /// The label under which this step binds its input for a `%` further along.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ancestor_label: Option<String>,
    /// Ancestor slots that still need to be resolved by an enclosing path.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seeking_parent: Vec<SlotId>,
}

/// The attributes a node holds, and what the evaluator alone reads of them.
#[derive(Debug, Clone, Default)]
struct Held {
    attrs: Attrs,
    /// [`Node::group_position`].
    group_position: usize,
}

/// The attributes of a node that has none.
static NO_ATTRS: Attrs = Attrs {
    keep_array: false,
    cons_array: false,
    tuple: false,
    focus: None,
    index: None,
    stages: Vec::new(),
    predicate: Vec::new(),
    group: None,
    ancestor: None,
    ancestor_label: None,
    seeking_parent: Vec::new(),
};

impl Attrs {
    /// Whether no attribute is set.
    fn is_empty(&self) -> bool {
        let Attrs {
            keep_array,
            cons_array,
            tuple,
            focus,
            index,
            stages,
            predicate,
            group,
            ancestor,
            ancestor_label,
            seeking_parent,
        } = self;
        !(*keep_array || *cons_array || *tuple)
            && focus.is_none()
            && index.is_none()
            && stages.is_empty()
            && predicate.is_empty()
            && group.is_none()
            && ancestor.is_none()
            && ancestor_label.is_none()
            && seeking_parent.is_empty()
    }
}

/// Where a variable read in a lambda's body, outside any lambda or block of its own, finds its
/// value in a frame that calls that lambda: one of its parameters, or none, so that the lookup
/// starts in the frame above without comparing the name with theirs (0.32 #6). Set when the
/// expression is processed. The evaluator uses it only once the frame shows a call of that
/// lambda, or of a partial application of it, so a place that does not fit is never used. A
/// lambda with two parameters of one name has none set: which of them holds depends on those
/// that a partial application supplied.
///
/// It is the evaluator's: a program that reads the tree matches a variable as
/// `NodeKind::Variable { name, .. }`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Param {
    /// The address of the lambda's [`LambdaDef`]; 0 when the read is in no lambda's body.
    pub(crate) lambda: usize,
    /// The parameter's index, or [`Param::NONE`] when the name is none of them.
    pub(crate) index: u32,
}

impl Param {
    /// The index of a name that no parameter has.
    pub(crate) const NONE: u32 = u32::MAX;
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A stage applied to each item of a step.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Stage {
    /// A predicate filter (`[expr]`): a boolean condition or a numeric index.
    Filter {
        /// The predicate.
        expr: Box<Node>,
        /// Byte span of the predicate including brackets.
        span: Span,
        /// The predicate is built from literals and variables, so it gives the same value for
        /// every item, and is evaluated once rather than once per item. In a tuple stream, which
        /// binds variables for each item, only a predicate of literals is.
        #[serde(skip)]
        constant: bool,
    },
    /// A position variable binding (`#$i`) that follows a filter.
    Index {
        /// Variable name without `$`.
        var: String,
        /// Byte span of the binding.
        span: Span,
    },
}

/// A group-by clause (`expr{key: value}`).
#[derive(Debug, Clone, Serialize)]
pub struct Group {
    /// Key/value expression pairs.
    pub pairs: Vec<(Node, Node)>,
    /// Byte span of the clause.
    pub span: Span,
}

/// A sort key in an order-by clause.
#[derive(Debug, Clone, Serialize)]
pub struct SortTerm {
    /// Sort in descending order (`>`).
    pub descending: bool,
    /// The key expression.
    pub expr: Node,
}

/// Walks a child on a stack [`grow`](crate::stack::grow) makes room on, unless the walk of one
/// before it failed: what calls a function for each child calls it for all of them. On
/// WebAssembly, whose stack does not grow, it fails with `D1011` where little is left; it is not inlined
/// there, for a level to take the room of one `grow`, whichever child it walks (0.41 #30).
#[cfg_attr(target_arch = "wasm32", inline(never))]
#[cfg_attr(not(target_arch = "wasm32"), inline)]
pub(crate) fn walk_on(walked: &mut Result<()>, walk: impl FnOnce() -> Result<()>) {
    if walked.is_ok() {
        *walked = match crate::stack::exhausted() {
            true => Err(crate::Error::new("D1011")),
            false => crate::stack::grow(walk),
        };
    }
}

impl Node {
    pub(crate) fn new(kind: NodeKind, span: Span, pos: usize) -> Self {
        Node {
            id: 0,
            kind,
            span,
            pos,
            position: 0,
            attrs: None,
            annotation: None,
            untraced: false,
        }
    }

    /// The step and sequence attributes set by `processAST`. Most nodes have none: they give
    /// attributes that are all empty.
    #[inline]
    pub fn attrs(&self) -> &Attrs {
        match &self.attrs {
            Some(held) => &held.attrs,
            None => &NO_ATTRS,
        }
    }

    /// Whether the node holds attributes: one that holds none has them all empty.
    #[inline]
    pub(crate) fn has_attrs(&self) -> bool {
        self.attrs.is_some()
    }

    /// The attributes of a node that holds any.
    #[inline]
    pub(crate) fn held_attrs(&self) -> Option<&Attrs> {
        self.attrs.as_ref().map(|held| &held.attrs)
    }

    /// The attributes, to set one: a node that had none now holds them.
    pub(crate) fn attrs_mut(&mut self) -> &mut Attrs {
        &mut self.attrs.get_or_insert_default().attrs
    }

    /// The attributes of a node that holds any, to change them.
    pub(crate) fn held_attrs_mut(&mut self) -> Option<&mut Attrs> {
        self.attrs.as_mut().map(|held| &mut held.attrs)
    }

    /// The UTF-16 offset just after the `{` of the node's group-by: the `position` of an error
    /// that a key raises, as in jsonata-js.
    pub(crate) fn group_position(&self) -> usize {
        self.attrs.as_ref().map_or(0, |held| held.group_position)
    }

    /// Sets [`Self::group_position`], for a node that has a group-by.
    pub(crate) fn place_group(&mut self, place: impl Fn(usize) -> usize) {
        if let Some(held) = &mut self.attrs
            && let Some(group) = &held.attrs.group
        {
            held.group_position = place(group.span.start + 1);
        }
    }

    /// Sets the ancestor slots the node still seeks; a node that seeks none holds nothing for
    /// them.
    pub(crate) fn seek(&mut self, seeking: Vec<SlotId>) {
        if !seeking.is_empty() || self.attrs.is_some() {
            self.attrs_mut().seeking_parent = seeking;
        }
    }

    /// Lets go of attributes that are all empty, and of the room their lists grew past their
    /// items, once the node is processed.
    pub(crate) fn trim_attrs(&mut self) {
        if let Some(attrs) = self.held_attrs_mut() {
            if attrs.is_empty() {
                self.attrs = None;
            } else {
                attrs.stages.shrink_to_fit();
                attrs.predicate.shrink_to_fit();
                attrs.seeking_parent.shrink_to_fit();
            }
        }
    }

    pub(crate) fn path(steps: Vec<Node>) -> Self {
        let span = match (steps.first(), steps.last()) {
            (Some(first), Some(last)) => first.span.to(last.span),
            _ => Span::default(),
        };
        let pos = steps.first().map_or(0, |s| s.pos);
        Node::new(
            NodeKind::Path {
                steps,
                keep_singleton_array: false,
            },
            span,
            pos,
        )
    }

    /// The node type name used by jsonata-js (`path`, `name`, `binary`, ...).
    pub fn type_name(&self) -> &'static str {
        match &self.kind {
            NodeKind::Path { .. } => "path",
            NodeKind::Binary { .. } => "binary",
            NodeKind::Negate { .. } | NodeKind::Array { .. } | NodeKind::Object { .. } => "unary",
            NodeKind::Name { .. } => "name",
            NodeKind::Variable { .. } => "variable",
            NodeKind::String { .. } => "string",
            NodeKind::Number { .. } => "number",
            NodeKind::Bool { .. } | NodeKind::Null => "value",
            NodeKind::Regex { .. } => "regex",
            NodeKind::Wildcard => "wildcard",
            NodeKind::Descendant => "descendant",
            NodeKind::Parent { .. } => "parent",
            NodeKind::Condition { .. } | NodeKind::Fallback { .. } => "condition",
            NodeKind::Block { .. } => "block",
            NodeKind::Bind { .. } => "bind",
            NodeKind::Apply { .. } => "apply",
            NodeKind::Function { .. } => "function",
            NodeKind::Partial { .. } => "partial",
            NodeKind::Placeholder => "operator",
            NodeKind::Lambda { .. } => "lambda",
            NodeKind::Transform { .. } => "transform",
            NodeKind::Sort { .. } => "sort",
            NodeKind::Template { .. } => "template",
            NodeKind::Error { .. } => "error",
        }
    }

    pub(crate) fn steps_mut(&mut self) -> Option<&mut Vec<Node>> {
        match &mut self.kind {
            NodeKind::Path { steps, .. } => Some(steps),
            _ => None,
        }
    }

    /// Visits this node and all its descendants in pre-order (children in source order), without
    /// recursion: the parser caps nesting at 1,000 levels, more than a small thread's stack may
    /// hold, or what an evaluation has left of a WebAssembly engine's (0.41 #13).
    pub fn walk<'a>(&'a self, f: &mut impl FnMut(&'a Node)) {
        let mut pending = vec![self];
        while let Some(node) = pending.pop() {
            f(node);
            let children = pending.len();
            node.for_each_child(|child| pending.push(child));
            pending[children..].reverse();
        }
    }

    /// Visits this node and all its descendants in pre-order, up to where `f` fails.
    pub(crate) fn walk_mut(&mut self, f: &mut impl FnMut(&mut Node) -> Result<()>) -> Result<()> {
        f(self)?;
        let mut walked = Ok(());
        self.for_each_child_mut(&mut |c| walk_on(&mut walked, || c.walk_mut(f)));
        walked
    }

    /// Calls `f` for each direct child, including predicates, group-by pairs and sort keys.
    pub fn for_each_child<'a>(&'a self, mut f: impl FnMut(&'a Node)) {
        match &self.kind {
            NodeKind::Path { steps, .. } => steps.iter().for_each(&mut f),
            NodeKind::Binary { lhs, rhs, .. }
            | NodeKind::Fallback { lhs, rhs, .. }
            | NodeKind::Bind { lhs, rhs }
            | NodeKind::Apply { lhs, rhs } => {
                f(lhs);
                f(rhs);
            }
            NodeKind::Negate { expr } => f(expr),
            NodeKind::Array { items } => items.iter().for_each(&mut f),
            NodeKind::Object { pairs } => pairs.iter().for_each(|(k, v)| {
                f(k);
                f(v);
            }),
            NodeKind::Condition {
                condition,
                then,
                otherwise,
            } => {
                f(condition);
                f(then);
                if let Some(e) = otherwise {
                    f(e);
                }
            }
            NodeKind::Block { exprs, .. } => exprs.iter().for_each(&mut f),
            NodeKind::Function { procedure, args } | NodeKind::Partial { procedure, args } => {
                f(procedure);
                args.iter().for_each(&mut f);
            }
            NodeKind::Lambda(def) => f(&def.body),
            NodeKind::Transform(def) => {
                f(&def.pattern);
                f(&def.update);
                if let Some(d) = &def.delete {
                    f(d);
                }
            }
            NodeKind::Sort { terms } => terms.iter().for_each(|t| f(&t.expr)),
            NodeKind::Template { parts } => parts.iter().for_each(|part| {
                if let TemplatePart::Expr { expression, .. } = part {
                    f(expression);
                }
            }),
            _ => {}
        }
        self.for_each_attr_child(f);
    }

    /// Calls `f` for each child held by the node's attributes, not by its kind: the filters of
    /// its stages and predicates, and its group-by pairs. A block's or a lambda's are evaluated
    /// in the frame around it, not in the block's or the call's.
    pub fn for_each_attr_child<'a>(&'a self, mut f: impl FnMut(&'a Node)) {
        let Some(attrs) = self.held_attrs() else {
            return;
        };
        for stage in attrs.stages.iter().chain(&attrs.predicate) {
            if let Stage::Filter { expr, .. } = stage {
                f(expr);
            }
        }
        if let Some(group) = &attrs.group {
            group.pairs.iter().for_each(|(k, v)| {
                f(k);
                f(v);
            });
        }
    }

    fn for_each_child_mut(&mut self, f: &mut impl FnMut(&mut Node)) {
        self.for_each_kind_child_mut(f);
        self.for_each_attr_child_mut(f);
    }

    /// Calls `f` for each child of the node's kind, without the children of its attributes.
    pub(crate) fn for_each_kind_child_mut(&mut self, f: &mut impl FnMut(&mut Node)) {
        match &mut self.kind {
            NodeKind::Path { steps, .. } => steps.iter_mut().for_each(&mut *f),
            NodeKind::Binary { lhs, rhs, .. }
            | NodeKind::Fallback { lhs, rhs, .. }
            | NodeKind::Bind { lhs, rhs }
            | NodeKind::Apply { lhs, rhs } => {
                f(lhs);
                f(rhs);
            }
            NodeKind::Negate { expr } => f(expr),
            NodeKind::Array { items } => items.iter_mut().for_each(&mut *f),
            NodeKind::Object { pairs } => pairs.iter_mut().for_each(|(k, v)| {
                f(k);
                f(v);
            }),
            NodeKind::Condition {
                condition,
                then,
                otherwise,
            } => {
                f(condition);
                f(then);
                if let Some(e) = otherwise {
                    f(e);
                }
            }
            NodeKind::Block { exprs, .. } => exprs.iter_mut().for_each(&mut *f),
            NodeKind::Function { procedure, args } | NodeKind::Partial { procedure, args } => {
                f(procedure);
                args.iter_mut().for_each(&mut *f);
            }
            // Definitions are only mutated while the tree is being built, when they are unique.
            NodeKind::Lambda(def) => {
                if let Some(def) = Arc::get_mut(def) {
                    f(&mut def.body);
                }
            }
            NodeKind::Transform(def) => {
                if let Some(def) = Arc::get_mut(def) {
                    f(&mut def.pattern);
                    f(&mut def.update);
                    if let Some(d) = &mut def.delete {
                        f(d);
                    }
                }
            }
            NodeKind::Sort { terms } => terms.iter_mut().for_each(|t| f(&mut t.expr)),
            NodeKind::Template { parts } => parts.iter_mut().for_each(|part| {
                if let TemplatePart::Expr { expression, .. } = part {
                    f(expression);
                }
            }),
            _ => {}
        }
    }

    /// Calls `f` for each child held by the attributes: the filters of its stages and
    /// predicates, and its group-by pairs.
    pub(crate) fn for_each_attr_child_mut(&mut self, f: &mut impl FnMut(&mut Node)) {
        let Some(attrs) = self.held_attrs_mut() else {
            return;
        };
        for stage in attrs.stages.iter_mut().chain(&mut attrs.predicate) {
            if let Stage::Filter { expr, .. } = stage {
                f(expr);
            }
        }
        if let Some(group) = &mut attrs.group {
            group.pairs.iter_mut().for_each(|(k, v)| {
                f(k);
                f(v);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    /// A compiled expression keeps its tree, and thousands of expressions evaluated in turn
    /// read theirs from memory, not from the processor's caches (0.40 #44): a node was 288
    /// bytes when it held its attributes.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_node_is_small() {
        assert!(size_of::<Node>() <= 104, "{} bytes", size_of::<Node>());
        // What every evaluation reads of a node, its kind and its attributes, comes first and
        // fits a line of the cache; the offsets an error reads come after.
        assert!(offset_of!(Node, kind) + size_of::<NodeKind>() <= 64);
        assert!(offset_of!(Node, attrs) + size_of::<usize>() <= 64);
        assert!(offset_of!(Node, span) >= 64 && offset_of!(Node, position) >= 64);
        assert!(
            size_of::<NodeKind>() <= 48,
            "{} bytes",
            size_of::<NodeKind>()
        );
    }

    #[test]
    fn only_a_node_with_attributes_holds_them() {
        let source = "($x := [1]; a.b[c > 1].d ~> $f; $x.e.f.g; h[0][]; i{j: k}; l@$m.n#$o)";
        let ast = crate::parse(source).unwrap();
        let (mut nodes, mut held) = (0, Vec::new());
        ast.root.walk(&mut |node| {
            nodes += 1;
            if let Some(attrs) = node.held_attrs() {
                assert!(!attrs.is_empty(), "{node:?}");
                assert_eq!(attrs.stages.capacity(), attrs.stages.len());
                assert_eq!(attrs.predicate.capacity(), attrs.predicate.len());
                held.push(&source[node.span.start..node.span.end]);
            }
            // A path keeps room for its steps and no more.
            if let NodeKind::Path { steps, .. } = &node.kind {
                assert_eq!(steps.capacity(), steps.len(), "{node:?}");
            }
        });
        assert_eq!(nodes, 32);
        assert_eq!(held, ["b[c > 1]", "h[0][]", "h[0][]", "i{j: k}", "l", "n"]);
    }
}
