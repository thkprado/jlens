from collections.abc import Callable
from datetime import datetime
from typing import Any, Literal, final

from typing_extensions import Self

from ._types import AuditResult, CaptureLimits, Read, Reads

__all__ = [
    "Document",
    "Expression",
    "Function",
    "JlensError",
    "__version__",
    "documents_memory_held",
    "native_memory",
    "set_documents_memory_limit",
    "union_read",
    "union_reads",
]

__version__: str

@final
class Expression:
    """A compiled JSONata expression. Compile once, then evaluate against any number of
    documents, from any thread."""

    def __new__(cls, source: str) -> Self:
        """Compiles a JSONata expression. Raises a `JlensError` on syntax errors."""

    @property
    def source(self) -> str:
        """The source text of the expression."""

    def evaluate(
        self,
        input: Any = None,
        bindings: dict[str, Any] | None = None,
        *,
        timeout: float | None = None,
        max_depth: int | None = None,
        max_steps: int | None = None,
        max_string_length: int | None = None,
        max_array_length: int | None = None,
        max_result_size: int | None = None,
        max_backtrack_stack: int | None = None,
        now: int | float | datetime | str | None = None,
        seed: int | None = None,
    ) -> Any:
        """Evaluates the expression against `input`: `dict`, `list`, `tuple`, `str`, `int`,
        `float`, `bool` and `None`, read one level at a time as the expression reaches it.
        `None` means no input document. Returns `None` for an undefined result or `null`.

        `bindings` maps names to values: `{"limit": 10}` defines `$limit`. The options limit the
        evaluation: `timeout` in seconds, `max_depth`, `max_steps`, `max_string_length`
        (bytes), `max_array_length` (items), `max_result_size` (bytes of JSON) and
        `max_backtrack_stack` (entries of a regular expression's backtrack stack); `now` fixes
        the clock (milliseconds since the epoch, a `datetime` or an ISO 8601 timestamp) and
        `seed` `$random()`. Raises a `JlensError` when the evaluation fails."""

    def evaluate_json(
        self,
        input: str | None = None,
        bindings: dict[str, Any] | None = None,
        *,
        timeout: float | None = None,
        max_depth: int | None = None,
        max_steps: int | None = None,
        max_string_length: int | None = None,
        max_array_length: int | None = None,
        max_result_size: int | None = None,
        max_backtrack_stack: int | None = None,
        now: int | float | datetime | str | None = None,
        seed: int | None = None,
    ) -> str | None:
        """Like `evaluate`, with the input document and the result as JSON text: `None` for an
        undefined result, `"null"` for `null`. The fields of the input that the expression does
        not read with `bindings` (`reads(bindings)`) are skipped while parsing, checked as JSON
        syntax only, unless a binding hides a built-in function the expression names. Other Python
        threads run during the evaluation."""

    def evaluate_document(
        self,
        document: Document,
        bindings: dict[str, Any] | None = None,
        *,
        timeout: float | None = None,
        max_depth: int | None = None,
        max_steps: int | None = None,
        max_string_length: int | None = None,
        max_array_length: int | None = None,
        max_result_size: int | None = None,
        max_backtrack_stack: int | None = None,
        now: int | float | datetime | str | None = None,
        seed: int | None = None,
    ) -> Any:
        """Evaluates the expression against a `Document` converted beforehand. Other Python
        threads run during the evaluation."""

    def evaluate_with_audit(
        self,
        input: Any = None,
        bindings: dict[str, Any] | None = None,
        *,
        level: Literal["off", "decisions", "full"] | None = None,
        limits: CaptureLimits | None = None,
        timeout: float | None = None,
        max_depth: int | None = None,
        max_steps: int | None = None,
        max_string_length: int | None = None,
        max_array_length: int | None = None,
        max_result_size: int | None = None,
        max_backtrack_stack: int | None = None,
        now: int | float | datetime | str | None = None,
        seed: int | None = None,
    ) -> AuditResult:
        """Evaluates the expression and records how the result was reached: at `level`
        `"decisions"` (the default) the nodes that decide something, at `"full"` every node, at
        `"off"` none. The input is converted whole first. Evaluation errors are reported in the
        result's `error`, not raised; an exception of a host function is reported with its
        `code` attribute (or the name of its type) and its text, and one that is not an
        `Exception` is raised. The evaluation lets other Python threads run."""

    def reads(self, bindings: dict[str, Any] | None = None) -> Reads:
        """The fields of the input and of the bindings the expression reads: an input cut down
        to them gives the same result. The functions in `bindings`, and those registered on the
        expression, read only their arguments, and are all there are: any other variable is a
        value. Without `bindings` it may be a function too, and a call that may reach one reads its
        context whole."""

    def builtins(self) -> list[str]:
        """The built-in functions the expression names, without the `$`, sorted and each once:
        an application that allows only some functions refuses the expressions that name
        others. A name counts wherever it is a variable, called or not (`$map(xs, $string)`
        names `string`, `($f := $max; $f(a))` names `max`), and where a variable or a binding
        of the same name takes the built-in's place. An expression that names `eval` may call
        any built-in, which only a binding of its name refuses there."""

    def register_function(
        self,
        name: str,
        implementation: Callable[..., Any],
        signature: str | None = None,
    ) -> None:
        """Makes `implementation` available as `$name` in every evaluation. With a `signature`
        (such as `<n-n?:n>`), arguments are checked before each call, as for built-in
        functions. A function of the same name in the bindings takes precedence. Raises a
        `JlensError` when the signature is invalid."""

@final
class Document:
    """A JSON document converted once, for evaluating several expressions (or one several
    times) against it. It can be shared between threads."""

    def __new__(cls, value: Any) -> Self:
        """Converts a Python value, with the rules of `Expression.evaluate`'s input. Raises a
        `JlensError` with code `U1001` when its JSON would pass the documents' memory limit
        (`set_documents_memory_limit`); each thread converts it the first time it evaluates
        against it."""

    @staticmethod
    def from_json(text: str, read: Read | None = None) -> Document:
        """Parses JSON text. Raises a `ValueError` when it is not valid JSON, and a `JlensError`
        with code `U1001` when its text or its conversion would pass the documents' memory
        limit (`set_documents_memory_limit`). With `read` (the
        `"input"` of `reads()` or of `union_reads()`), the fields it leaves out are skipped,
        checked as JSON syntax only, and the document serves the expressions it comes from as
        the whole one would."""

    def memory_size(self) -> int:
        """The bytes the document holds in memory, outside Python's objects: its source (its
        JSON text, or the JSON a Python value was converted to), and its conversion on each
        thread that keeps one, this one included, which converts it first if it has not, as an
        evaluation would, and raises a `JlensError` (`U1001`) as it would when that conversion
        would pass the documents' memory limit. A conversion is counted as it is made. The bytes
        are those asked of the allocator, which rounds each allocation up, so `native_memory()`
        grows by somewhat more."""

@final
class Function:
    """A JSONata function passed to a host function, such as the lambda in
    `$retry(function() {...}, 3)`. Calling it applies the function with the context value
    `null`; arguments and the result are converted as for a host function. It is valid until the
    host function returns: calling it later raises a `JlensError` with code `U1005`."""

    @property
    def arity(self) -> int:
        """The number of parameters the function declares."""

    def __call__(self, *args: Any) -> Any:
        """Applies the function. Raises a `JlensError`, or the exception a host function
        raised, when it fails."""

def native_memory() -> tuple[int, int]:
    """The native memory the package holds, in bytes: what its allocator has committed now, and
    at most since the package was loaded. `jlens.native_memory()` names them."""

def set_documents_memory_limit(limit: int | None) -> None:
    """Limits the memory the documents hold in the process, together, in bytes: the source of
    each (its JSON text, or the JSON a Python value converts to), and each thread's conversion of
    each, counted before it allocates. `None` removes the limit; there is none until one is set.
    What would pass it has the threads drop conversions that no evaluation uses, which they make
    again when they need them: the calling thread first, then each of the others at its next call.
    When that makes no room, the document is not made, or the evaluation whose thread converts it
    fails: both raise a `JlensError` with code `U1001` and token `documents`, holding nothing,
    while the other documents and evaluations go on. A source's bytes are given back when its
    document is gone, and a conversion's when its thread drops it: for room, or once the document
    is gone, at the thread's next conversion or when it ends. What is held stays held under a lower
    limit. Raises a `TypeError` when `limit` is not an `int` (a `bool` is not one here), and a
    `ValueError` when it is negative or past 64 bits."""

def documents_memory_held() -> int:
    """The bytes the documents hold now against their limit: their sources and their
    conversions, with the room conversions under way have set aside, 64 KiB each at most. They
    are counted whether a limit is set or not."""

def union_reads(reads: list[Reads] | tuple[Reads, ...]) -> Reads:
    """What any of several expressions reads: an input cut down to the union gives each of them
    its result. Raises a `ValueError` when an item is not in the form `Expression.reads`
    returns."""

def union_read(reads: list[Read] | tuple[Read, ...]) -> Read:
    """What several expressions read of one value: the union of `Read`s, such as one expression's
    `"input"` and another's binding. `True` absorbs any read, and fields read by several reads
    unite their reads; an empty list gives `{}`, which unites with any read to that read. Raises a
    `ValueError` when an item is not a `Read`."""

class JlensError(Exception):
    """A JSONata error. Offsets count code points, the unit of `str`."""

    code: str
    """The JSONata error code, such as `S0201` or `T2001`."""
    position: int | None
    """Where the error was raised in the expression."""
    start: int | None
    """The start of the part of the expression the error is about."""
    end: int | None
    """The end of that part."""
    token: str | None
    """The token the error is about."""
    value: Any
    """The value the error is about, or `None`."""
