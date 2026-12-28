"""JSONata for Python: jlens, a JSONata engine written in Rust.

Compile an expression once with :class:`Expression`, then evaluate it against any number of
documents. A document evaluated many times can be converted once into a :class:`Document`.
Errors raise :class:`JlensError`, which carries the JSONata error code.
"""

from . import _jlens
from ._jlens import (
    Document,
    Expression,
    Function,
    JlensError,
    __version__,
    documents_memory_held,
    set_documents_memory_limit,
    union_read,
    union_reads,
)
from ._types import AuditResult, CaptureLimits, ErrorInfo, NativeMemory, Read, Reads

__all__ = [
    "AuditResult",
    "CaptureLimits",
    "Document",
    "ErrorInfo",
    "Expression",
    "Function",
    "JlensError",
    "NativeMemory",
    "Read",
    "Reads",
    "__version__",
    "documents_memory_held",
    "native_memory",
    "set_documents_memory_limit",
    "union_read",
    "union_reads",
]


def native_memory() -> NativeMemory:
    """The native memory the package holds, now and at most since it was loaded. The count costs
    the evaluations nothing, as the allocator counts when it asks the operating system for memory
    and not at each allocation; a call takes some 60 µs."""
    current, peak = _jlens.native_memory()
    return NativeMemory(current, peak)
