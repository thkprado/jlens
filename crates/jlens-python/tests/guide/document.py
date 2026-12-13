from jlens import Expression

order = {"items": [{"price": 10, "qty": 2}, {"price": 2.5, "qty": 4}]}
# ANCHOR: document
from jlens import Document

rules = [Expression("$count(items) > 1"), Expression("$sum(items.(price * qty)) > 25")]
document = Document(order)  # or Document.from_json(text)
assert [rule.evaluate_document(document) for rule in rules] == [True, True]
# ANCHOR_END: document

# ANCHOR: memory
import jlens

held = document.memory_size()  # its source, and its conversion on each thread that keeps one
memory = jlens.native_memory()  # what the package holds in all, now and at its peak
assert memory.current >= held and memory.peak >= memory.current
# ANCHOR_END: memory

# ANCHOR: limit
from jlens import JlensError

# Once, at start-up: what the documents may hold together, below the container's limit.
jlens.set_documents_memory_limit(2 << 30)

try:
    large = Document.from_json('{"items": [{"price": 10, "qty": 2}]}')
    total = rules[1].evaluate_document(large)
except JlensError as e:
    if e.code != "U1001":
        raise
    # Past the limit, on this thread: nothing of it is held. Refuse the document, or retry it
    # once others are gone.
# ANCHOR_END: limit
assert total is False
# The limit is the process's: the other tests share it.
jlens.set_documents_memory_limit(None)
