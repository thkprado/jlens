# Performance notes: 0.41

How the measurements of roadmap 0.41 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
[the plan](../src/architecture/roadmap.md).

## #11: the limits in the core

Before is `f7d26842`, the commit under the item's.

### What each finding took

On the Ryzen, release, one evaluation or compilation each, with a counting allocator (its peak) and
every step counted:

| What | Before | After |
|---|---:|---:|
| A recursion through a function of 33,000 parameters, within 40,000 steps | 2,880 MB, 1.0 s | 0.6 MB, 0.007 s |
| 2,000 partial applications of one of 10,000 | 1,344 MB, 1.5 s | 0.3 MB, 0.001 s |
| Calls of a function of 33,000 parameters whose body binds a name, within 40,000 steps | 2,692 MB, 3.6 s | 0.1 MB, 0.016 s |
| 30,000 partial applications, one of another, then 9,000 lookups of `$sum` | 1.9 s | 0.020 s |
| 100,000 of them | 8.7 s | 0.063 s |
| Compiling 120,000 `%` in 900 nested arrays, 241 KB | 884 MB, 0.27 s | 31.7 MB, 0.060 s |
| Compiling `[%,[%,…]]`, 900 levels | 299 MB, 0.126 s | 13.9 MB, 0.029 s |

Under a timeout of 100 ms, a function of the host that takes 20 ms, called in a `$map` or a `$reduce`,
ran 83 to 248 times, and fifty objects that take 100 ms each to read were read whole. The six cases tried
took 1 to 5 s, and stop at 0.10 s.

### The most an evaluation takes with every limit on

The findings were met one by one, so what others may be left was looked for by construction: each
built-in, operator and form of the tree as the body of one loop, of two, of a recursion and of a
`$reduce`, over inputs that make each step hold the most (functions of 33,000 parameters, objects of 900
fields, texts of 100 KB), some 3,220 expressions, with every limit on and 6,000 steps. `$f` has 33,000
parameters and `$o` 900 fields:

| | Before | After |
|---|---:|---:|
| `$f(?)` in two loops, one in the other | 5,341 MB, 7.6 s | 0.3 MB, 0.001 s |
| `$f(?)` in a loop of 990 | 2,662 MB, 3.9 s | 0.2 MB, under 0.001 s |
| a recursion that keeps each `$f(?)` | 1,738 MB, 1.9 s | 0.2 MB, 0.001 s |
| `$f` with 33,000 `?` in two loops | 1,948 MB, 5.5 s | 134 MB, 0.06 s |
| `$spread($o)` in two loops | 365 MB | 204 MB, 0.29 s |
| compiling a nested text of 100 KB | 198 MB | 21 MB, 0.19 s |

Nothing takes more than `$spread` now, nor longer than 0.38 s; with a full audit, 219 MB and 0.45 s.
`$spread` was no finding: each object it made had room for four fields and holds one.

`crates/jlens-capi/tests/limits_memory.rs` keeps a part of this as a property, 64 cases in CI under a
bound of 256 MiB. It fails on the code before within 5 to 21 cases, and passes 5,600 in a release build.
Running the old side needs filters: ten processes of it held 5 GB each.

### Counting a long lookup

A lookup passes the frames around it, and compares its name with each parameter of those that are
calls. Written first in the lookup itself, the count took 6% of `recursion`, whose lookups pass two
frames. An evaluation now counts only once something can have made so many of them, a function of more
than 64 parameters or `$eval` in a frame 64 deep, a flag that a lookup tests.

**The path the flag missed.** The property that compares the steps of an evaluation with those of its
audit ran 4,000 cases in a release build and found one, `$max($$.a.b)`: the fast path of `$x.a.b` looks
`$x` up itself, and counted nothing. The property's 256 cases had passed for a second reason. Its
nested calls of `$eval` ended in a tail call, which runs in the frame of the first call, as in
jsonata-js, so that the lookups it was about passed two frames. An exact comparison settles what a random
limit finds by chance: the least number of steps that lets an evaluation end, by bisection, against
those its audit counts. Over 93 forms it takes 4 s and found the path in 15 of them, and no other. The
conformance suite, which made that comparison for each case as it is, now makes it too with the case
inside a function of 1,100 parameters, where each lookup takes a step: 36 cases fail without the fix.

### The evaluation's path

`cargo xtask ab` on the M1, twelve rounds, the medians, with eleven cases of calls, variables and
frames beside those of `benches/cases.json`; *aligned* is ten rounds built with functions and loops
aligned (`-align-all-functions=6`, `-align-all-nofallthru-blocks=5`); the instructions are callgrind's,
on x86-64 under Linux, of 20 evaluations (40 less 20):

| Case | Before | After | Time | Aligned | Instructions |
|---|---:|---:|---:|---:|---:|
| `recursion` | 227 µs | 233 µs | +2.6% | +0.2% | −0.8% |
| three functions that call one another | 66.5 µs | 66.2 µs | −0.5% | +1.1% | −0.7% |
| a function in a function | 154 µs | 154 µs | −0.2% | +1.2% | −0.7% |
| a block that binds two names in a function | 96.1 µs | 96.8 µs | +0.7% | +3.2% | −0.3% |
| a body that binds a name | 98.1 µs | 92.2 µs | −6.0% | −5.7% | −7.5% |
| an argument left out | 35.0 µs | 34.4 µs | −1.9% | −3.5% | −3.4% |
| a partial application, called | 38.6 µs | 36.6 µs | −5.1% | −2.7% | −4.4% |
| one made for each item | 108 µs | 66.3 µs | −38.5% | −37.0% | −26.5% |
| one of a built-in | 46.3 µs | 47.0 µs | +1.4% | +1.0% | +1.2% |
| three variables read | 43.3 µs | 43.7 µs | +1.0% | +2.3% | +0.2% |
| `$eval` of a short text | 26.0 µs | 25.8 µs | −0.8% | −0.4% | −1.4% |
| `$map` inside `$eval` | 32.1 µs | 31.8 µs | −1.0% | +2.0% | −1.3% |
| `path` | 247 ns | 252 ns | +2.0% | +4.8% | +1.0% |
| the other eighteen | | | −1.1 to +2.8% | −1.4 to +2.5% | −3.8 to +0.5% |

A fixed number of evaluations on the M1, `/usr/bin/time -l`, the run of five with the fewest cycles, says
how much of that is work:

| Case | Instructions | Cycles, as built | Cycles, aligned |
|---|---:|---:|---:|
| `recursion` | −0.8% | +2.4% | −4.3% |
| three functions that call one another | −0.7% | +1.9% | −4.5% |
| a block that binds two names in a function | +0.2% | +2.1% | −3.6% |
| three variables read | +0.5% | +1.9% | −4.1% |
| a partial application of a built-in | +1.3% | +0.9% | +1.9% |
| `path`, from JSON | +0.6% | +0.9% | +0.6% |
| `path`, against a `Document` | +1.6% | +3.4% | +7.6% |

Calls, variables and frames do the work they did, and the 2% are where the code was placed. On ARM an
evaluation pays 28 more instructions, once: 4 ns of the 104 of `path` against a `Document`, the shortest
there is. On x86-64 that one runs 19 fewer, and the one from JSON 32 more.

### A timeout, where the host is read or called

An evaluation without a timeout does no more than before. One with a timeout reads the clock once more, at
the least, when it reads its input from the host, and once for each call of a function. On the M1, all with a
timeout that never expires; the Python and Java rows are the medians of eight runs a side, but for the
`$map` in Python, the least of five:

| Evaluated | Before | After | |
|---|---:|---:|---:|
| Native, `cargo xtask ab --mode source`: `path` | 414 ns | 460 ns | +11.1% |
| `index into 10,000 items`, `index in a variable` | 728, 814 ns | 772, 880 ns | +6.0, +8.1% |
| one of 2,000 rules | 2.29 µs | 2.41 µs | +5.2% |
| the other cases that read an input | | | +0.2 to +2.9% |
| Python, a rule that compares four fields of nested `dict`s | 1,097 ns | 1,156 ns | +5.4% |
| `$count(items[price > 10 and c = 'x'])` over 1,000 `dict`s | 193.6 µs | 198.3 µs | +2.4% |
| `$sum(items.(price * quantity))` | 151.8 µs | 153.6 µs | +1.2% |
| `$map` of a Python function over 1,000 numbers | 224.1 µs | 234.0 µs | +4.4% |
| Java, the same rule over `Map`s | 1,554 ns | 1,633 ns | +5.1% |
| `$map` of a Java function over 1,000 numbers | 340 µs | 356 µs | +4.6% |
| one call of it | 938 ns | 968 ns | +3.2% |

Read after each value, without the groups of up to 16, the clock had cost `items.price` over `dict`s a fifth
of its time. Without a timeout, the same evaluations in Python and Java read −2.7 to +0.4%, and
`python.py ab` −4.3 to +2.5% over its 36 numbers.

**A trap.** The least of five runs a side said +10.8% for the filter in Python and +15.4% for `$map` in Java,
without a timeout, where nothing had changed: one process of one side had drawn a fast run. Over eight runs a
side the medians are 192 and 192 µs, and 332 and 329, and the JVM's `$map` runs at 280 or at 330 µs on
either side. It runs 4.0 million instructions on both, by the difference between 24,000 and 8,000
evaluations. Compare medians, and look at each run before looking for a cause.

### Compiling

Passing the ancestors on, in place of a copy at each level, costs an expression without `%` nothing. On the
M1, seven rounds, the medians of 37 texts: those of `benches/cases.json`, a rule, texts of one form a
thousand times and three `$eval`. They take 4.7% less (300 `%`) to 0.7% more time, but for a long comment,
+1.6%, whose fastest rounds are 0.2% apart; and the 15 of them counted run from 3.6% fewer to 1.3% more
instructions.

### Regular expressions

Compiling 1 MB of each pattern on the Ryzen, the time and how often the compiler asks its limits. What
repeats a complement keeps it now; what nests them asks for the ranges it merges:

| Pattern | Before | After |
|---|---:|---:|
| `[\S\S…]`, flags `iv` | 6.80 s, 139,649 | 5.59 s, 178,223 |
| `[\P{L}\P{L}…]`, `iv` | 3.57 s, 123,633 | 2.43 s, 110,743 |
| `[\S][\S]…`, `iv` | 1.23 s, 64,942 | 0.51 s, 84,229 |
| `[\S--\D]…`, `iv` | 1.31 s, 61,401 | 0.59 s, 80,688 |
| `[^` nested 250 deep around `a`, `iv` | 1.06 s, 2,072 | 1.10 s, 52,723 |
| the same around `\p{L}` | 2.07 s, 2,933 | 2.25 s, 104,669 |
| `[[^a][^a]…]`, `iv` | 3.05 s, 30,762 | 3.23 s, 68,848 |
| the first, the fifth and the last with the flag `v`; `\S…`, `a…`, `[ab]…` | 0.04 to 0.55 s | the same |

The time between two questions fell from 514 to 21 µs for the nested ones. A class that repeats a large
set, `[\p{L}\p{L}…]`, still merges it each time, up to some 6 s for 1 MB, each merge counted. Leaving out
an operand that the set already holds was not tried, to keep the fork near `regress`.

### Size

794 KiB gzipped, of the 800 of the budget; 790 before. Partial applications by place take 1.3 KB of the 8.2
KB that the module grew before compression, the names of one that hide one another 1.1, and the
count of long lookups 1.6.

## #12: the core's answers

Before is `64c05ad6`, the commit under the item's.

### Checking what a partial application is given

A partial application of a built-in passed on what it was given, and now checks it as a direct call does.
With the check that direct calls had, that cost more than the rest of the call: 500 calls of
`$append(?, 1)` took 125% more time, 210 ns each where they had taken 93, and those of
`$substring(?, 0, 1)` 44%. The check asked of every call which parameter takes which argument, by a match
that can backtrack: it wrote the types of the arguments to a list, matched it against the parameters and
copied the arguments to another. A call such as `$substring(s, 0, 1)` needs none of that.

The check now looks first whether each argument goes to the next parameter, from the first, or from the
second when the first takes the context, with the parameters left over optional. The general match
would find the same, so the arguments stay where they are, and no memory is taken. Any other call goes
through that match, as before. A unit test compares the two over every signature of up to three
parameters, of three types with each of six modifiers, and every list of up to three arguments of five
kinds, with two contexts and with none.

`cargo xtask ab` on the M1, twelve rounds, the medians, with fifteen cases of what the item changes beside
those of `benches/cases.json`; *old check* is a partial application checked as direct calls were, a run
of its own:

| Case | Before | Old check | After | Time |
|---|---:|---:|---:|---:|
| `regex`: `$contains` in a filter | 57.7 µs | 59.1 µs | 41.2 µs | −28.6% |
| `number formatting` | 11.4 µs | 11.3 µs | 8.66 µs | −23.8% |
| `sort + map` | 160 µs | 160 µs | 139 µs | −13.0% |
| `strings` | 40.3 µs | 40.6 µs | 36.3 µs | −10.1% |
| 2,000 rules in a row | 2.07 µs | 2.10 µs | 1.77 µs | −14.7% |
| 2,000 rules in turn | 2.16 µs | 2.17 µs | 1.85 µs | −14.0% |
| the other fourteen of `cases.json` | | −2.6 to +0.8% | | −1.9 to +0.8% |
| a lambda with a signature of numbers | 137 µs | 138 µs | 96.4 µs | −29.5% |
| of an array | 164 µs | 164 µs | 132 µs | −19.2% |
| of one that takes the context | 115 µs | 116 µs | 59.1 µs | −48.7% |
| of optional ones, left out | 135 µs | 135 µs | 104 µs | −23.3% |
| `$substring(0, 1)`, on the context | 243 µs | | 164 µs | −32.6% |
| `$string()`, on the context | 110 µs | | 111 µs | +1.1% |
| a group-by over 500 numbers | 173 µs | 172 µs | 125 µs | −27.4% |
| dates, written and read | 288 µs | 288 µs | 268 µs | −6.8% |
| `$append(?, 1)`, called | 46.8 µs | 105 µs | 62.6 µs | +33.7% |
| the same, made for each item | 95.9 µs | 147 µs | 104 µs | +8.1% |
| `$substring(?, 0, 1)`, called | 162 µs | 234 µs | 148 µs | −8.9% |
| `$sum(?)` of a number, which gave nothing | 23.7 µs | 82.1 µs | 52.6 µs | +122% |
| a partial application of a lambda, unchecked | 37.0 µs | 37.7 µs | 37.9 µs | +2.6% |
| ranges of four | 68.8 µs | 69.8 µs | 70.2 µs | +2.1% |
| an object of two keys | 50.3 µs | 49.9 µs | 50.3 µs | −0.1% |

What a partial application of a built-in still pays is 32 ns a call, the check itself.

### Size

796 KiB gzipped, of the 800 of the budget; 794 before.

## #14: the Java package

Before is `cbeb523d`, the commit under the item's. The JDK is OpenJDK 25.0.5.1 on the three systems.

### The first evaluation of a JVM

Microseconds from the start of `main` to the first result of `1 + 1`, a new JVM each time, the two
packages in turn; medians:

| | Before | After |
|---|---:|---:|
| M1, the library already in the temporary directory (20 JVMs of each) | 124.0 ms | 104.8 ms |
| M1, the library copied there first (10) | 250.7 ms | 217.5 ms |
| Ryzen under Windows, the library there (20) | 199.6 ms | 181.1 ms |
| Ryzen under Windows, copied first (3) | 248.3 ms | 199.1 ms |
| Ryzen under Linux (WSL 2, glibc), the library there (21) | 246.5 ms | 222.0 ms |
| Ryzen under Linux, copied first (10) | 266.3 ms | 233.4 ms |
| M1, after that, the first over Java objects (20) | 6.9 ms | 7.3 ms |
| Ryzen under Windows, the same (21) | 12.7 ms | 14.1 ms |
| Ryzen under Linux, the same (21) | 13.1 ms | 16.3 ms |

The package now reads the file and checks its permissions, and still takes less, as what it no longer
does costs more. The first call of each in a new JVM, on the Ryzen, where the JDK's code for it runs
interpreted:

| First call | Time |
|---|---:|
| SHA-256 of the library's 5 MB | 48 to 51 ms |
| `Files.createTempFile`, which asks for random numbers | 49 ms |
| `String.replaceAll`, on the user's name | 3.6 ms |
| a loop over its characters, in its place | 0.03 ms |
| the CRC-32 of the 5 MB, which the JVM has in its own code | 4 ms |
| the owner and the entries of a file on Windows | 3.5 ms |
| the first interface made over a method handle, which frees the native objects | 11 ms |
| the library inflated from the JAR | 35 ms |
| on Linux, what the process has mapped, by `Files.lines` and a stream | 17.3 ms |
| the same by a loop, in its place | 6.4 ms |

The last but two is left: each JVM inflates the library to know its length and checksum, which the JAR
could hold.

The first evaluation over Java objects took 18.5 ms on the Ryzen at first: to tell which maps hold their
values, the reader made an instance of each of some 40 of the JDK's classes, with a stream. It compares
the seven most common classes first now, and makes the others, in 4 ms, when it meets one that is none of
them. No loop over a warm JVM shows any of this: each was measured in new JVMs.

### Documents dropped without being closed

300 documents of 0.9 MB of text, 6.2 MB each with its conversion, dropped as soon as they are made, under
a limit of 500 MB, on the Ryzen with `-Xmx1g`; the median of three JVMs, which differ by 7% at most:

| | Made | Collections | In all | The slowest document |
|---|---:|---:|---:|---:|
| Before: the first 80 fill the limit | 80 | none | 890 ms | 7 ms |
| After | 300 | 3, of 12 ms in all | 1,204 ms | 64 ms |
| After, with 400 MB of live heap | 300 | 4, of 95 ms in all | 1,234 ms | 79 ms |
| Each closed, before | 300 | none | 980 ms | 8 ms |
| Each closed, after | 300 | none | 1,004 ms | 10 ms |

The Serial and the Z collectors, and G1 with `-XX:+ExplicitGCInvokesConcurrent`, make the 300 too; with
`-XX:+DisableExplicitGC` they are 80, as before. Of 2,000 documents kept, under a limit of 60 MB, 9 are
made; the 1,991 refused ask for 6 collections, of 30 ms in all, and take as long as before (5.2 s): after
one that found nothing, no other is asked for during 20 times what it took, then twice as long each time.

Small documents dropped among large ones that the limit refuses whatever is collected had each refusal ask
for a collection at first, as each found some: 200 refusals took 5,520 ms, where the limit alone took 584.
After one that made no room for anything refused, none is asked for during 20 times what it took: 570 ms.
Eight threads that never close, under a limit of 20 documents of 0.24 MB and their conversions, had 343 of
400 refused, and have 3: each is tried again once, and others can take the room meanwhile.

The thread refused frees what the collection found itself, by the weak references that the collection
cleared. It waited for the `Cleaner`'s thread at first, until that had freed nothing for 10 ms: 100
documents with room for one took 2,776 ms so, and take 698; with 128 threads that keep the machine busy,
60 took 6,551 ms, and take 3,595.

### What an object costs to make and close

Nanoseconds, on the Ryzen, the two packages with one library, the best of seven of each JVM and the median of
the JVMs:

| | Before | After |
|---|---:|---:|
| A document of 7 bytes, made and closed | 670 | 742 |
| An expression, compiled and closed | | +1.6% |
| A call of a host function | | +0.2% |
| 100 calls, from a `$map` | | +1.4% |

Of the document's 72 ns, 32 tell one closed from one dropped, and 40 keep the weak reference by which the
thread that the limit refused finds it.

What eight threads that make and close small documents at once wait for was there before: 19 µs for each
document of 10 or 1,000 bytes, where one thread alone takes 0.8 or 1.0, so that the eight make fewer in all. The
samples of their stacks are in the calls that make, read and free buffers of the C API's, of which a
document takes some nine locks (an evaluation takes none since 0.40 #48).

### Reading Java objects

A map that may compute its values is asked for each field when the evaluation reaches it, which is a call
back each, where the fields read were written ahead. A map of a class that holds its values but does not
tell so, neither the JDK's nor `Serializable`, takes 1.5 to 3 times as long to read as a `HashMap`. Those
that hold them are read as before. 1,000 maps of three fields each, on the Ryzen, the two packages with one
library; microseconds, the median of six JVMs of each:

| | `$sum(items.price)`, before | After | `items[price > 98].id`, before | After |
|---|---:|---:|---:|---:|
| `LinkedHashMap` | 131.7 | 131.3 | 236.4 | 240.4 |
| `TreeMap` | 130.5 | 128.0 | 236.4 | 236.1 |
| `ConcurrentHashMap` | 135.1 | 133.0 | 242.2 | 245.5 |

The smallest evaluations over Java objects take some 25 to 50 ns more on the M1: 3 to 5% of an item read by its
index from a list, which takes 1.05 µs, and of `$count(items)`, which takes 0.68. A program of those alone, seven
or nine JVMs of each package in turn, looked for the cause. The new library under the old classes takes 14 to
22 ns of them, though nothing that an evaluation runs in it changed: where its code lies did. The check of a
class takes none that shows: a reader that takes every map and list for one that holds its values is as slow,
over an item, a length or 141 maps. Nor does any other part give time back when it alone is as before: a strong
reference in place of the weak one by which the stubs find their methods, one method for all of the reader's
operations or one for each, and no `Integer` made for an index. The class of the last map or list met is kept
only for those that are not of the seven most common, which are compared first: without it, 1,000 `TreeMap`s
took 5% longer to sum on the Ryzen. There, the same program takes as long with either package, within 2%.

### The evaluation's path

`cargo xtask java-compare ab` on the M1, three rounds of the workload with 1,000 items; how much more time the
new package takes, and how many more evaluations a second it makes on threads:

| | Rows | From the least to the most | Median |
|---|---:|---:|---:|
| Documents, converted once | 24 | −2.0 to +2.2% | +0.4% |
| JSON text at each call | 24 | −6.4 to +3.9% | +0.4% |
| Java objects, made once | 24 | −7.0 to +6.8% | +2.2% |
| Java objects, made from JSON text at each call | 24 | −0.7 to +2.2% | +0.8% |
| Threads, over JSON text: 1, 2, 4, 8 and 1,000 virtual ones | 5 | −0.8 to −0.2% | −0.7% |
| The same over Java objects | 5 | −1.4 to −0.5% | −0.9% |

Four rows differ by more than 5%, in every run. Two take less, `$` over Java objects (0.39 µs) and `recursion`
over JSON text. Two take more, `$count(items)` over Java objects and `index into 10,000 items`, the smallest
evaluations of the paragraph above; the same item by a variable, 1.39 µs, takes as long as before. Five rounds
with 100,000 items too, of the code before the last changes to the reader and to the limit, had given
medians within 1.3 points of these, and the threads −0.1 to +0.5% over JSON text and −2.0 to −1.2% over Java
objects.

The rules with a host function (`java-compare functions`), of the code before those changes too, have no row
marked: the medians on 1 to 200 threads and on virtual ones are −0.3 to +3.6%.
