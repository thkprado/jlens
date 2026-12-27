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

Before is `cbeb523d`, the commit under the item's. The JDK is OpenJDK 25.0.5.1 on the three systems. The
item came in two commits: the first, `a053b4fe`, left to the guide what an evaluation may wait for, had
only a collection make room under the documents' limit, and had each JVM inflate the library; "after" is
the second, which put better methods in their place.

### The first evaluation of a JVM

Microseconds from the start of `main` to the first result of `1 + 1`, a new JVM each time, the two
packages in turn; medians:

| | Before | After |
|---|---:|---:|
| M1, the library already in the temporary directory (20 JVMs of each) | 124.3 ms | 96.3 ms |
| M1, the library copied there first (10) | 251.0 ms | 221.9 ms |
| Ryzen under Windows, the library there (21) | 176.5 ms | 146.6 ms |
| Ryzen under Windows, copied first (11) | 219.6 ms | 185.1 ms |
| Ryzen under Linux (WSL 2, glibc), the library there (21) | 239.7 ms | 186.8 ms |
| Ryzen under Linux, copied first (10) | 263.2 ms | 231.9 ms |
| M1, after that, the first over Java objects (21) | 6.8 ms | 7.4 ms |
| Ryzen under Windows, the same (21) | 10.9 ms | 11.9 ms |
| Ryzen under Linux, the same (21) | 12.5 ms | 14.2 ms |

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

The last but two was left at first, as each JVM inflated the library to know its length and checksum: the
first evaluation took 104.3 ms so on the M1, and 163.2 under Windows. The JAR's directory lists both, which
the JDK reads for any entry it opens, so that only the JVM that copies the library inflates it.

The first evaluation over Java objects took 18.5 ms on the Ryzen at first: to tell which maps hold their
values, the reader made an instance of each of some 40 of the JDK's classes, with a stream. It compares
the seven most common classes first now, and makes the others, in 4 ms, when it meets one that is none of
them. No loop over a warm JVM shows any of this: each was measured in new JVMs.

### Documents dropped without being closed

300 documents of 0.9 MB of text, 6.2 MB each with its conversion, dropped as soon as they are made, on the
Ryzen with `-Xmx1g`; the median of three JVMs, which differ by 7% at most:

| | Made | Collections | In all | The slowest document |
|---|---:|---:|---:|---:|
| Limit of 500 MB, before: the first 80 fill it | 80 | none | 871 ms | 7 ms |
| The same, by a collection alone | 300 | 3, of 13 ms in all | 1,177 ms | 69 ms |
| The same, after | 300 | none | 1,137 ms | 10 ms |
| Limit of 200 MB, before | 32 | none | 325 ms | 6 ms |
| The same, by a collection alone | 300 | 9, of 44 ms in all | 1,155 ms | 30 ms |
| The same, after | 300 | 1, of 5 ms | 1,135 ms | 15 ms |
| The same, by a collection alone, with 400 MB of live heap | 300 | 10, of 203 ms in all | 1,332 ms | 48 ms |
| The same, after | 300 | 1, of 18 ms | 1,149 ms | 30 ms |
| Limit of 500 MB, each closed, before (11 JVMs) | 300 | none | 959 ms | 7 ms |
| The same, after (11) | 300 | none | 1,034 ms | 10 ms |

The conversions of the documents dropped are the thread's own, which it drops before the limit refuses, so
that only their texts wait for a collection.

The 75 ms more that the closed ones take are where the library's code lies under Windows, and none of its
work. A program of the conversion alone runs 35.5 million instructions for each document with the core of
either commit, and takes 2.40 ms under Linux with both. With every block of the library aligned to 32 bytes
(`-C llvm-args=-align-all-nofallthru-blocks=5`), which makes it 11% larger, the closed ones take 936 ms, and
961 with the library of `a053b4fe` built so.

The Serial and the Z collectors, and G1 with `-XX:+ExplicitGCInvokesConcurrent`, made the 300 by the
collection alone too; with `-XX:+DisableExplicitGC` they were 80, as before. Of 2,000 documents kept, under
a limit of 60 MB, 9 were made, and 62 are, as their conversions make room for their texts. The others,
refused, ask for 6 collections, of 29 ms in all: after one that found nothing, no other is asked for during
20 times what it took, then twice as long each time.

Small documents dropped among large ones that the limit refuses whatever is collected had each refusal ask
for a collection at first, as each found some: 200 refusals took 5,520 ms, where the limit alone took 584.
After one that made no room for anything refused, none is asked for during 20 times what it took: 570 ms.
They take 3,960 since the conversions make room, 20 ms each: that of the document kept, as large, gives way
to that of the one refused, which nearly ends before the room does, and is tried twice. Eight threads that
never close, under a limit of 20 documents of 0.24 MB and their conversions, had 344 of 400 refused; 4 to 17
were by a collection alone, with 31 collections, and none is now, with 5.

The thread refused frees what the collection found itself, by the weak references that the collection
cleared. It waited for the `Cleaner`'s thread at first, until that had freed nothing for 10 ms: 100
documents with room for one took 2,776 ms so, and take 698; with 128 threads that keep the machine busy,
60 took 6,551 ms, and take 3,595.

### The limit, with the documents open

Twelve documents of 720 KB of text, 6.8 MB each with one conversion, kept open; each thread evaluates over
every one three times. On the Ryzen under Windows, three JVMs of each, which differ by a few evaluations:

| | Before | After |
|---|---|---|
| One thread, a limit of 64 MB | 9 made; 27 evaluations, 0.7 ms each | 12 made; 36, 5.5 ms each |
| The same, made by a thread that does nothing else | 9 made; all evaluations refused, 2.7 ms each | 12 made; all refused, 2.7 ms each |
| Four threads, 128 MB | 18 to 22 evaluations of 144; the others refused | 144, 7.0 ms each |
| Four threads, 256 MB | 88 to 91 of 144 | 144, 7.1 ms each |

Under 256 MB, too, each evaluation converts its document again, though 40 of the 48 conversions would fit:
the threads go over the documents in the same order, and what a thread drops, the one used the longest ago,
is what it needs next. A thread that makes no more calls keeps its conversions, as the second row has it.

A refusal waited 50 ms for the other threads at first, whatever had been refused just before. What a wait in
vain asked for stays asked for since, and nothing is waited for again during 200 ms.

Each wake-up of the thread that waits asked for room again at first, and two or three documents were dropped
for one that was asked for. Under Windows a thread that waits on a condition variable is woken by whoever
tells another whose address falls in the same place of the system's table (`WaitOnAddress`): 1.8 million
times in 1.5 s with one at the same offset in another page of 4 KiB, and never at the other offsets tried.
Only one thread gives at a time now, and nothing more is asked for meanwhile.

### What an object costs to make and close

Nanoseconds, the median of the medians of five JVMs of each, on virtual threads; on platform threads they
are within 8% of these:

| | Ryzen, before | after | M1, before | after |
|---|---:|---:|---:|---:|
| A document of 20 bytes, made and closed | 807 | 658 | 543 | 404 |
| A document of 900 bytes | 971 | 829 | 695 | 558 |
| The first, by eight threads at once | 18,806 | 7,059 | 21,139 | 12,491 |
| The second, by eight threads at once | 19,010 | 7,240 | 23,917 | 13,362 |
| `id + 1` over JSON text | 700 | 695 | 409 | 391 |
| `a + b` over a map | 862 | 893 | 460 | 471 |
| `$f(id) + 1`, with a host function | 1,598 | 1,639 | 711 | 765 |

The first commit added 72 ns to a document on the Ryzen: 32 tell one closed from one dropped, and 40 keep the
weak reference by which the thread that the limit refused finds it. The second has its text cross in the
thread's buffer, where it had a buffer of its own: a document takes one lock of a table that the threads
share as it is made and one as it is freed, where its buffer took four more. What eight threads at
once still wait for is the table of the documents.

The last two rows are of evaluations that the watch looks at, as they may call Java: the thread of each is
written down, and erased. That takes 12 ns over the map on the M1, and none that shows with the host
function; on the Ryzen 19 and 54 ns, where on platform threads, of which nothing is written, the same
classes take 6 and 22 more. These are of a program with one case for each JVM, after 1.2 s of it, and of the
old classes and the new over the new library, six JVMs of each. In the table the host function's row has the
JVM's compiler in it still, as the first case of its program: its 54 ns on the M1 are not there otherwise.

### Evaluations that wait

Milliseconds until all had ended, on a JVM whose scheduler has four carriers
(`-Djdk.virtualThreadScheduler.parallelism=4`); the median of three JVMs after, and one before:

| What each waits for | Windows, before | after | Linux, before | after | macOS, before | after |
|---|---:|---:|---:|---:|---:|---:|
| 32, for another virtual thread | never | 38 | never | 41 | never | 28 |
| 1,500, for another virtual thread | never | 83 | never | 126 | never | 122 |
| 1,500, for 50 ms | 19,000 | 419 | 19,000 | 480 | 22,100 | 515 |
| 64, for an answer from a socket after 50 ms | 848 | 119 | never | 152 | 981 | 127 |
| 1,500, for the same | 19,700 | 539 | never | 849 | 22,400 | 502 |

On macOS the 1,500 sockets have 16 servers: a system that keeps 128 connections waiting to be accepted resets
those past them, and the host function fails.

An evaluation that waits keeps a platform thread, the carrier, and what that thread allocated. What the
process has resident for each of 200 that wait, by the text they read:

| | Linux, as Ubuntu sets large pages (`madvise`) | Linux, large pages for all memory (`always`) | macOS |
|---|---:|---:|---:|
| 20 bytes | 0.13 to 0.22 MB | 2.1 MB | 0.26 MB |
| 19 KB | 0.34 MB | 3.5 MB | 0.58 MB |
| 97 KB | 0.77 MB | 4.2 MB | 1.0 MB |

The allocator's count, which `NativeMemory` gives, rises 33.4 MB for each whatever is evaluated, as it counts
the 32 MiB that it reserves for a thread. A bound by that count would allow few: the package's counts 2 MiB
for a carrier, the documents and the texts.

1,500 evaluations of 20 ms each over one document of 622 KB, which each carrier converts for itself, took 256
conversions and 1.6 GB with no bound. With it they take 0.4 s in a JVM of `-Xmx2g`, and 2.1 s with 256 or 512
MB, on fewer carriers.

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

These are the first commit's. The second against the first, in seven rounds of the rows over documents and
JSON text: −10.5 to +1.7% over documents converted once, −0.1% in the median, and −3.2 to +5.1% over JSON
text, −0.2%. The one row marked is `recursion` over JSON text, 5.1% more, which had taken 6.4% less with the
first.

The rules with a host function (`java-compare functions`), of the code before those changes too, have no row
marked: the medians on 1 to 200 threads and on virtual ones are −0.3 to +3.6%. The second commit against the
first has one, which takes 7.4% less.

## #15: host functions and values in the packages

Before is `c7705fe0`, the commit under the item's. All on the M1, with OpenJDK 25.0.5.1, Python 3.14.11 and
Node.js 24.23.

### What crosses, and what it takes

Ten million numbers in Java and Python, three million in WebAssembly, one evaluation in a process of its own:
the most native memory, that of the module in WebAssembly, in MiB, and the time in milliseconds.

| | Java, before | after | Python, before | after | WebAssembly, before | after |
|---|---:|---:|---:|---:|---:|---:|
| An argument of a host function | 1,280, 423 | 564, 298 | 992, 437 | 536, 291 | 234, 247 | 144, 126 |
| The result of a function that it calls | 1,020, 448 | 564, 308 | 992, 431 | 536, 292 | 234, 249 | 144, 126 |
| Its own result | 992, 301 | 992, 297 | 992, 267 | 992, 268 | 411, 326 | 411, 325 |
| An argument of a function that it calls | 1,084, 305 | 1,084, 303 | 992, 267 | 992, 266 | 411, 326 | 411, 326 |

The first two were made `serde_json::Value`s on their way, 72 bytes for each number, and go straight into the
package's own form; the last two still are. An object that holds one list of a million ones ten times took
1,176 MiB and 338 ms as the argument of a Java function, and takes 392 and 195: the memory that it takes as the
evaluation's result. In WebAssembly the evaluation's own list is 96 MiB of each figure.

A module's memory only grows. A program that ran the four cases in one gave the third 57 MiB more after than
before: the first had left it less room.

### The errors that a host function catches

One evaluation whose host function catches an error for each item of a list:

| | Before | After |
|---|---:|---:|
| Java, 400,000 errors of a JSONata function | 2,259 ms; 406 MiB of heap and 192 of native memory held at the end | 1,828 ms; none held |
| Python, 80,000 exceptions of a Python function | 1,187 ms; 95 MiB held | 121 ms; none |
| Python, 80,000 errors of a JSONata function | 163 ms; 97 MiB held | 124 ms; none |
| WebAssembly, 32,000 exceptions of a JavaScript function | 4,754 ms | 383 ms |
| WebAssembly, 32,000 errors of a JSONata function | 313 ms; 7.0 MiB of the module held | 299 ms; 0.5 |

Each new exception was compared with all those before it in Python and WebAssembly, so that twice as many took
almost four times as long: 370 ms for 8,000 in WebAssembly, 1,275 for 16,000. They take 98 and 194 now.

### A call

Nanoseconds for each call, by what the function is given. For Rust, the median of nine processes of the fastest
of seven evaluations; for WebAssembly, of five and five:

| | Rust, before | After | WebAssembly, before | After |
|---|---:|---:|---:|---:|
| Nothing | 71 | 67 | 540 | 527 |
| A number | 104 | 97 | 897 | 670 |
| A short text | 123 | 116 | 912 | 816 |
| A small object | 743 | 742 | 3,109 | 2,525 |
| A list of 3,737 texts | 90,984 | 90,326 | 390,608 | 134,507 |
| A function, which it calls with a number | 195 | 194 | 2,876 | 2,653 |
| A function that calls one that throws, caught | 344 | 350 | 20,091 | 11,899 |

In WebAssembly a value that is no array or object is made without the list of operations that builds the
others: a number took 0.2 µs through it. The result of an evaluation gains the same.

In Rust, a host function that takes its arguments from the call and one that is given JSON have one path. The
first version of this change took 7% more instructions for each call given a number, half of them for a closure
around the function that is given JSON. No measure of a release calls a host function in Rust, and only a
program made for it showed that (`cargo xtask ab` gets one, #4). A flag does without the closure, where an
`enum` of the two kinds made a function's value 8 bytes larger, and a recursion that calls no host function
take 0.8% more instructions. A scalar now drops at once, not by the loop that drops deep values, which spent
150 of the 1,870 instructions of a call given a number that returns one. They are 1,755 now.

### A list as an argument

`$count(items[$given(code, $prefixes)])`, where the host function is given a list of 3,737 prefixes with each of
1,410 codes, and reads no more than its size; milliseconds, the median of three processes:

| | Before | After | Each code looked up in JSONata, `$substring(code, 0, 8) in $prefixes` |
|---|---:|---:|---:|
| Java | 198 | 121 | 6.6 |
| Python | 203 | 103 | 6.9 |
| WebAssembly | 559 | 200 | 8.3 |

### The evaluation's path

- **The core**: `callgrind` counts the same instructions for the benchmark's 18 cases, over a value and over a
  document: 31 of the 36 within 0.1% of before, the other five −0.6 to +0.1%. `cargo xtask ab`, ten rounds:
  the 40 rows are −2.0 to +1.8%, 20 of them over a value and 20 over a document.
- **WebAssembly**: of the 54 cases, those whose result is a number or a short text take less:
  `path` −16% over a document (0.65 to 0.55 µs), an item by its index −12%, by a variable −8%, and 3 to 4% less
  over an object. The others are −3.7 to +1.1%; the geometric means −0.6% over an object, +0.2% over JSON text and
  −2.8% over a document.
- **Python**, `python.py ab`, five rounds: 35 of the 36 rows are −0.9 to +2.1%. `sort + map` over an
  object read +4.7%, with a spread of 6%: alone, in 15 processes of each build, it reads −2.8%, and `path`
  over a document, the +2.1%, −0.1%.
- **Java**, `java-compare functions`, seven rounds: the rules that call a host function take 1.0, 3.5 and
  8.2% less over 1, 19 and 141 items, the last with a spread of 23%, and the median of their tasks, on 1 to
  200 threads and on virtual ones, 1.7 to 4.4% less. No row takes over 2.0% more. The tasks of the rules
  without a host function, over a document, read 5 to 8% less in the median too, which nothing that changed
  explains: timed one by one, the same rules read −1.7 to +0.1%.

### Size

797 KiB gzipped, of the 800 of the budget; 796 before.
