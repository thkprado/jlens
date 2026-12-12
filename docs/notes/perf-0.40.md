# Performance notes: 0.40

How the measurements of roadmap 0.40 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan, in [the roadmap](../src/architecture/roadmap.md#040-what-the-java-adoption-shows).

## #1: the memory a document holds

**What it costs, and where.** Nothing on the evaluation's path: `Document::memory_size` walks a
document only when asked, and mimalloc's counters of committed memory are kept by mimalloc at each
commit and decommit, with or without `MI_STAT`. The C API and the Python package keep one count of
a conversion per document and count the threads that keep one: an atomic addition when a thread
converts the document, a subtraction when it drops the conversion.

**Why the walk is not made with the document.** Timed on the Ryzen (Windows, release), 16.3 MB of
text, 80,000 items of eight fields with longer strings than below: `Document::parse` 85 ms, the
walk 20 ms, three runs each. The walk reads memory the parse wrote, so skipping the division of a
share where an allocation has one holder changed nothing (20 ms). Made with every document, it
would have added a quarter to the conversion; made on the first call that asks, it costs only
those who ask.

**The count against the allocator.** Through the C API, in one process with nothing else running
(a temporary test, removed): the text built with its capacity reserved, so that the freed buffers
of a growing `String` are not there for the conversion to reuse, then copied into a buffer and
taken by `jlens_document_take`; `jlens_native_memory` read before and after, the text added to
the difference as it was allocated before. 19.7 MB of text, 80,000 items of the guide's eight
fields (`id`, `sku`, `name`, `price`, `qty`, `tags` of three strings, `attrs` of three fields,
`note`), Windows, release:

| Document | Counted (`jlens_document_memory`) | Committed (difference + text) | Counted / committed |
|---|---|---|---|
| whole | 106.7 MB (5.41 times the text) | 124.6 MB (6.32) | 0.86 |
| cut to `items.price` | 33.1 MB (1.68) | 31.7 MB (1.61) | 1.04 |

The allocator rounds each allocation up to a size class, and the parse leaves memory it freed (an
array's items grown by doubling, the table of keys) committed for reuse. A first run without the
text's capacity reserved gave 1.20 for the whole document, the conversion reusing what the text's
growth had freed: a difference of commits is only a measure in a process that has freed little
before it.
