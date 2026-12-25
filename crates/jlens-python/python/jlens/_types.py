"""The types of the values `Expression.evaluate_with_audit` takes and returns, and of those
`Expression.reads` returns."""

from typing import Any, Dict, List, Literal, NamedTuple, TypedDict, Union

__all__ = ["AuditResult", "CaptureLimits", "ErrorInfo", "NativeMemory", "Read", "Reads"]


class NativeMemory(NamedTuple):
    """The native memory the package holds, as `jlens.native_memory()` reads it: what its
    allocator, mimalloc, has committed from the operating system. Python's own objects are not
    in it: they keep the interpreter's allocator. Memory the package freed and the allocator
    keeps for reuse still counts. On Linux and macOS it is the allocator's count of the memory it
    made writable, which the kernel backs page by page as it is written, an arena at a time: it
    grows in steps of 64 MiB, larger past eight arenas. On Windows the allocator commits memory
    a region of 32 MiB at a time, so the count starts at 32 MiB and grows in such steps; a
    region it frees leaves the count at once, while the system gets it back when the allocator
    next returns memory, so after threads end or documents are dropped the process may hold
    more than `current` for a while."""

    current: int
    """The bytes held now."""
    peak: int
    """The most bytes held since the package was loaded."""


class CaptureLimits(TypedDict, total=False):
    """Bounds on what an audit captures."""

    max_items: int
    """Items kept from an array (and fields from an object) in captured values. Default 10."""
    max_string: int
    """Characters kept from a string, and from an object's key, in captured values. Default 200."""
    max_depth: int
    """Nesting depth kept in captured values. Default 4."""
    max_rejected: int
    """Rejected items kept as samples per filter. Default 5."""
    max_nodes: int
    """Nodes recorded in the tree, the root included; past it, a node is dropped, its
    parent adopting its recorded descendants and filters. Default 10000."""
    max_source: int
    """Characters of source text kept per node. Default 200."""


class ErrorInfo(TypedDict):
    """The fields of a `JlensError`, as an audit reports them."""

    code: str
    message: str
    position: int | None
    start: int | None
    end: int | None
    token: str | None
    value: Any


class AuditResult(TypedDict):
    """The result of `Expression.evaluate_with_audit`."""

    result: Any
    """The result; `None` when it is undefined or `null`, or when the evaluation failed."""
    error: ErrorInfo | None
    """The error, when the evaluation failed."""
    audit: dict[str, Any]
    """The audit tree, as `jlens eval --audit json` prints it: `header`, `root`, `nodeCount` and
    `truncated`. Its spans count code points."""
    explanation: dict[str, Any]
    """Why the result was reached: `result`, the result or the error as text, and `lines`."""
    explanation_text: str
    """`explanation` as text, as printed by `jlens eval --explain`."""


Read = Union[Literal[True], Dict[str, "Read"]]
"""What an expression reads of a value: `True` for the whole value; a `dict` for only the fields
it lists, each with its own `Read` (of a list, its items, each read the same way; of a scalar,
the scalar). An empty `dict` needs the value but none of its fields, as `$count` does."""


class _ReadsBindings(TypedDict):
    bindings: Dict[str, Read]
    """The bindings the expression reads, by name (without the `$`), those it may bind itself
    among them (`locals`)."""


class Reads(_ReadsBindings, total=False):
    """What an expression reads of its input and of its bindings, given by `Expression.reads`."""

    input: Read
    """Absent when the expression does not read its input."""
    locals: List[str]
    """The names of `bindings` that the expression binds itself wherever it reads them, though
    maybe not every time: a label (`@$o`) of a path that may end before it, a variable assigned
    in a branch. Where it is not bound, such a name is the application's variable: nothing, for
    an application that has none. The other names are of the application alone. Absent when there
    is none."""
    everyBinding: Literal[True]
    """Set when the expression may read any binding whole, as `$eval` can: keep all bindings."""
