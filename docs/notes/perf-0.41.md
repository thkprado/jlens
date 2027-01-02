# Performance notes: 0.41

How the measurements of roadmap 0.41 were made: methods, traps and intermediate numbers that the
[performance page](../src/architecture/performance.md) leaves out. The item numbers are those of
the plan, whose table the tag keeps in
[the roadmap](https://github.com/thkprado/jlens/blob/v0.41.0/docs/src/architecture/roadmap.md#041-what-040-left);
[the roadmap's history](../src/architecture/roadmap-history.md#041) sums it up.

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

### Evaluations that many threads start (0.41.1 #4)

Before is 0.41.0 as published, and *the patch* that of the outside review, which fills a queue for a new carrier and not
for an idle one. The JDK is 25.0.5 on the three systems, and a program of its own starts four bursts 200 ms apart in
a JVM of four processors (`-XX:ActiveProcessorCount=4`) with the library of 0.41.0. Milliseconds until the first had
ended: one JVM of 0.41.0, and the median of five of the others, or three on Linux and for the sockets on macOS:

| Who starts them | Windows, before | patch | after | Linux, before | patch | after | macOS, before | patch | after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1,000 threads, one each | 16,012 | 256 | 188 | 17,644 | 662 | 463 | 19,300 | 262 | 202 |
| 300 threads, one each, for virtual threads that are there already | 19,504 | 109 | 99 | 21,106 | 161 | 156 | 21,537 | 103 | 101 |
| 16 event loops, 60 each at once | 15,917 | 180 | 146 | 18,264 | 209 | 194 | 19,285 | 162 | 128 |
| 64 threads, five each, one after the other | 20,491 | 96 | 94 | 22,391 | 132 | 127 | 23,893 | 101 | 93 |
| 100 threads, ten each, for a socket after 20 ms | 480 | 361 | 366 | 22,425 | 395 | 382 | 422 | 371 | 371 |

On Windows with 8 processors, the 300 threads take 18.1 s before and 0.08 after, and 200 threads, five each, 18.7 and
0.13. With 16 they take 36.0 s and 0.09, and 36.6 and 0.13.

**The first burst does not tell.** The three later ones, median and longest:

| | Windows, patch | after | Linux, patch | after | macOS, patch | after |
|---|---:|---:|---:|---:|---:|---:|
| 1,000 threads | 96, 1,778 | 83, 208 | 222, 235 | 217, 286 | 82, 1,536 | 85, 337 |
| 300 threads | 169, never in 4 s | 73, 159 | 71, 161 | 78, 279 | 104, never in 4 s | 37, 133 |
| 16 event loops | 40, 181 | 70, 92 | 30, 109 | 62, 105 | 39, 192 | 74, 102 |
| 64 threads | 71, 226 | 38, 57 | 87, 130 | 41, 45 | 87, 186 | 41, 56 |
| 100 threads and a socket | 343, 387 | 320, 355 | 673, 923 | 268, 279 | 370, 382 | 337, 375 |

With the patch 3 of the 29 later bursts of 300 threads on Windows and the M1 had none of their evaluations done after
4 s, in a pool of 60 carriers. Two or three virtual threads that compute without end beside 300 evaluations show it
at once: the second burst stopped in both JVMs tried, where after the change each of 72 bursts ends, in 0.1 to 2.9 s. The
event loops are the one row where the patch is quicker, by some 30 ms in the median. A part of it is that the patch is
still raising the parallelism when a burst ends, which leaves the next more carriers: from equal beginnings, 600 to
700 ms later, they take 69 and 90 ms on Windows, 84 and 95 on the M1.

**What the watch starts**, beside what the JDK's own call does as it raises the parallelism. Over five bursts on
Windows it had to start some 26 to 59 times, and 15 to 45 of these more than one: 6,000 to 27,000 empty virtual
threads in all, and 4,103 at most for one carrier. In a service at work on the M1, over 4.5 s, 30 to 81 times in some
300 looks, and 590 to 2,800 in all. The looks take 55 to 59 ms of those 4.5 s with 20 or 60 requests at a time, and
357 with 200, of which 219 are the one that starts the first 200 carriers.

**A service at work** on the M1, eight processors, two seconds of each JVM, patch and after in turn: 44,232 and 46,207
evaluations a second of 200 requests that wait for 2 ms (eight JVMs of each), 8,613 and 8,572 of 60 that wait for
5 beside four virtual threads that compute (six), which compute as much. One run of each had read 43,311 and 39,333.
0.41.0 cannot be compared: it stood still for 26 s as the service began, in each of three runs.

**Each part alone.** With the queue filled for idle carriers only, a first burst takes 212 to 296 ms where it takes 158
to 165 with both (1,000 threads), 172 to 217 where 122 to 136 (the event loops) and 137 to 148 where 81 to 93 (64
threads). With one idle carrier woken at each look, later bursts beside two and three virtual threads that compute
take 787 and 940 ms on Windows, and 454 and 780 with all; 1,432 and 1,736 on the M1, and 1,354 and 1,538. Neither stops, so
`CarriersTest` tells neither apart.

**Java 27** (27.0.1.1, in WSL): 0.41.0 passes both cases of the test and never stops, as its scheduler wakes or starts a
carrier when the parallelism is raised. Java 26's does too, by its source. Later bursts of 200 threads that wait for a
socket take 1,342 ms there with 0.41.0, and 275 after; those of the first three rows take what they took.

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

## #13: the WebAssembly package

Before is `1bd40e35`, the commit under the item's, and 0.40.0 the package on npm. On the M1 with Node.js 24.23,
unless it says otherwise.

### What the module holds

Its code by crate before, in KB, not compressed: `jlens-core` 724, `jlens-schema` 362, `jlens-regress` 361,
`hashbrown` 91, `serde_json` 89, `jlens-wasm` 88; and 409 of data. The matcher of the regular expressions, some 60 KB,
was there four times, as each type of interrupt gets one of its own: a search that counts its steps gave it a closure,
where the others give a pointer. With the closure behind a pointer it is there twice, and the module 11 KiB smaller
gzipped, of which what this item added took 6 back: 792 of the 800 of the budget, where it was 797.

What else would make it smaller, tried and not taken, in KiB gzipped: `wasm-opt -Oz` 783, `-O3 -Os` 781, and
`-Os --converge` 779, which takes 61 s instead of 20. Left for when it is needed, with `opt-level = "z"` for
`jlens-schema`, and what is there many times over: 45 KB of sorts, 25 of the code that drops values, 13 of the one
that grows hash tables. The tables of Unicode take 38.5 KiB gzipped.

### A memory that grows ahead

The allocator asked the engine for 64 KiB at a time. Past 64 MiB, V8 runs a full collection of the page's garbage at each
growth, whatever it asks for. The memory now grows by a quarter of its size, 1 MiB at least and 128 at most, from safe
code: what makes values looks, every few of them, whether the memory has grown, and then asks the allocator for a block of
that size and gives it back, which leaves the allocator with the pages. Milliseconds, and the module's memory at the end:

| | Before | After |
|---|---:|---:|
| The first `evaluateJson` of 30 MB | 29,428, 247 MiB | 761, 268 MiB |
| The first of 10 MB | 1,050 | 251 |
| `Document.fromJson` of 18 MB | 1,047 | 278 |
| `inferSchema` of the same | 811 | 406 |
| `$eval` of a text of 18 MB | 11,169 | 1,945 |
| 24 MB of small documents | 63, in 122 growths | 39, in 10 |
| An evaluation that builds 16 MB | 125, in 258 | 97, in 3 |

By an eighth of its size, the first took 907 ms and 271 MiB.

That left the module several times as large where documents, expressions and language services are let go of without
`free()`: in Node.js 20 to 24, and in Safari, its growths are most of what has the collector free them, and each now came
after a quarter more. Since 0.41.1 (#2) the memory grows by 1 MiB once those freed since it last grew held a quarter of
it, and from there by twice as much each time, up to the quarter. A document tells what it held by a walk, as its
`memorySize()` does, and the others by the length of their text. The module's memory, in MiB, after 18 s of making one
after another, with a turn of the event loop between them, in Node.js 24 on the M1; the three versions made about as many:

| | 0.40.0 | 0.41.0 | 0.41.1 |
|---|---:|---:|---:|
| 19,000 documents of 65 KB | 130 | 1,260 | 206 |
| The same, the last 500 kept | 295 | 1,522 | 475 |
| The same, one in ten kept | 655 | 1,643 | 862 |
| 195,000 expressions of 125 characters | 50 | 177 | 70 |
| 110,000 language services, of a schema of 1 KB | 67 | 346 | 95 |
| 10,500 of a schema of 27 KB | 89 | 724 | 111 |
| 19,000 of a document, an expression and a service in turn | 95 | 982 | 122 |

Documents of 900 KB go on growing it in any version, 21,000 of them in 210 s to 1,013 MiB in 0.40.0 and to 1,164 in 0.41.1.
In 0.41.0 the first 4,100 took it to 2,314, where the others had 497 and 596, and some 16,500 to the 4 GiB that a module can
have (by the review's measure), where most calls fail.

By engine, for 4,000 of those documents, with the seconds that they took. Node.js 26, Edge and Firefox collect once the
memory has about doubled since they last did, however it grew, or for garbage of the application's own, of which there is
little here: Edge at 64, 166, 294 and 550 MiB with 0.40.0, whose 1,592 growths each took some milliseconds. There the version
changes little but the time, and `free()` is what keeps the memory down, to 6 MiB in all of them:

| | 0.40.0 | 0.41.0 | 0.41.1 |
|---|---:|---:|---:|
| Node.js 20, 22 and 24 | 75 to 77 | 397 | 87 to 100 |
| Safari 27.3 | 71, 9.8 s | 487, 8.1 s | 160, 8.9 s |
| Node.js 26 | 321, 7.5 s | 619, 5.7 s | 527, 5.8 s |
| Edge 159 | 631, 19.9 s | 748, 3.9 s | 719, 4.0 s |
| Firefox 162 | 755, 5.4 s | 877, 5.3 s | 729, 5.0 s |

Safari's engine lets the memories of up to eight modules grow in place, and copies any other whole at each growth. In its shell with
every memory so (`--useWasmFastMemory=false`), 2,000 of those documents take 6.2 s in 0.40.0, 1.7 in 0.41.0 and 1.9 in 0.41.1, and
leave 92, 433 and 305 MiB: a step of 1 MiB comes only after a quarter of the memory was let go of, so that what it copies is
in proportion to what was made. The language service does not grow the memory ahead, in any of the three: there FHIR's schema takes
0.36 to 0.43 s to load, and 0.13 to 0.17 where the memory grows in place.

What growing ahead gained is there still, on the M1: the first `evaluateJson` of 30 MB takes 494 ms, where 0.41.0 takes
490, that of 10 MB 166 and 171, `Document.fromJson` of 18 MB 209 and 201 with its `free()`, `inferSchema` of the same 290
and 294, and `$eval` of a text of 18 MB 1,208 and 1,213; 3,000 documents of 65 KB that are kept take 26 growths in
both. The benchmark's 54 evaluations take 0.3% less to 0.1% more in the mean of each form.

### The engine's stack

What a recursion takes of it for each byte of the module's own stack, in the compilers of the engine: the most of
119 forms of the language, each eight times around the recursive call, and that of a function of the host that calls
back, whose own frames come between. A look asks for two bytes, and 48 KiB, and Safari's engine for six times as much;
past eight calls back, one in four looks:

| | x86-64 | Through the host | ARM64 | Through the host |
|---|---:|---:|---:|---:|
| Before, Node.js 24 | 3.9 | | | |
| Node.js 20 (V8 11.3), which has it ask for half as much again | 2.57 | 2.48 | 2.97 | 2.75 |
| Node.js 22 (V8 12.4) | 1.81 | 2.41 | 1.95 | 2.53 |
| Node.js 24 (V8 13.6) | 1.95 | 2.35 | 2.31 | 2.70 |
| Node.js 26 (V8 14.6) | 1.97 | 2.33 | 2.06 | 2.46 |
| Edge 159 | 1.79 | 2.89 | | |
| Firefox 162 | 2.75 | 6.10 | | |
| Safari of macOS 27.3.1, the first evaluations | | | 9.72 | 7.71 |
| the same, after 40 evaluations | | | 4.39 | 2.80 |
| Its engine's own shell, in the interpreter alone | | | 5.20 | 4.74 |
| the same, in its baseline compiler alone | | | 11.73 | 9.86 |
| the same, all optimized | | | 3.20 | 2.31 |

The most are `$reduce`, `$sort` and `$filter`, whose function calls, and the least 0.6, of `$f($n - 1) + 1`. Thirty shapes
chosen by hand had shown 2.1 at most on ARM64. In Safari a function runs in the baseline compiler for a moment, each at
another, so that what a page shows is less than what it takes there: the shell, `jsc`, runs everything in the compiler it
is told to. The first version asked for five times as much, and an evaluation in a worker ran out of the stack all the same.

A walk over a value takes up to 210 bytes of V8's stack a level on x86-64 and 240 on ARM64, 360 of Firefox's, and 2,120 of
that baseline compiler's, for 16 to 160 of the module's, which tell nothing of it. It looks every 64 levels, 10 in Safari.

Random recursions, of up to five of the 119 forms one within another, in one function or in two that call each other, with
a function of the host that calls back or none, audited or not, at the default `maxDepth` or a higher one, from a random
point of the stack with at least seven tenths of it left: 417,484 runs in 24 combinations of an engine, its compilers, a
page or a worker, and a processor. Others go as deep as the stack lets them, and call there what takes most of it at once
(a regular expression, a compile, a value nested 400 levels, the package again from the host): 57,887 runs in 19
combinations. In `jsc`, with a worker's stack and in each of its compilers, 42,620 and 42,149. Every one ended with a value or
with an error of jlens. The first version had passed all but six of these, which showed Safari's baseline compiler.

The stack there is: 984 KiB in Node.js and in a page of Chrome or Edge, and 500 in a Web Worker of theirs; 1.9 MB
in a page of Firefox and 1 MB in its workers; 4,982 KiB in a page of Safari and 391 to 416 in its workers. A thread of
Node.js has 4 MB less 192 KiB, or what `resourceLimits.stackSizeMb` says.

The calls of `$f := function($n) { $n <= 0 ? 0 : … }` that fit with `maxDepth` raised, once the module has run for a
while, not audited and audited. In the worker, 0.40.0's ended with V8's `RangeError`, and every other with `D1011`:

| | Node.js 24, x86-64: 0.40.0 | Now | ARM64: 0.40.0 | Now | A worker of Edge 159: 0.40.0 | Now |
|---|---:|---:|---:|---:|---:|---:|
| `{'a': 1} ~> \|$\|{'b': $f($n - 1)}\|` | 235, 227 | 246, 221 | 201, 194 | 202, 185 | 117, 97 | 117, 106 |
| `[$n, $n]^($f($n - 1))` | 333, 298 | 340, 305 | 285, 275 | 290, 261 | 145, 139 | 162, 146 |
| `{'a': $f($n - 1)}` | 349, 310 | 364, 325 | 322, 284 | 304, 275 | 175, 141 | 175, 157 |
| `[$n][$f($n - 1)]` | 387, 334 | 387, 344 | 351, 300 | 333, 299 | 173, 162 | 185, 164 |
| `[$f($n - 1)]` | 423, 401 | 442, 384 | 384, 327 | 376, 331 | 219, 168 | 212, 184 |
| `$f($n - 1) + 1` | 437, 380 | 441, 384 | 400, 345 | 377, 332 | 194, 182 | 212, 185 |
| `$sum($f($n - 1))` | 775, 705 | 802, 735 | 684, 629 | 676, 627 | 338, 347 | 383, 355 |

And in a worker of Safari's at the default `maxDepth`, where each of 0.40.0's ended with a `RangeError`: the first evaluation
of a module, which the engine interprets, and one after 300 small ones:

| | First, 0.40.0 | Now | After 300, 0.40.0 | Now |
|---|---:|---:|---:|---:|
| `{'a': 1} ~> \|$\|{'b': $f($n - 1)}\|` | 24 | 20 | 59 | 59 |
| `[$n, $n]^($f($n - 1))` | 31 | 30 | 114 | 99 |
| `{'a': $f($n - 1)}` | 37 | 31 | 125 | 104 |
| `[$n][$f($n - 1)]` | 44 | 32 | 130 | 108 |
| `$f($n - 1) + 1` | 68 | 58 | 151 | 125 |
| `$sum($f($n - 1))` | 91 | 78 | 277 | 238 |
| `$map([$n], function($x) { $f($n - 1) })` | 86 | 62 | 426 | 348 |

What it costs. A look for 112 KiB takes 10 µs in V8, 15 to 20 in Firefox and 5 to 9 in Safari. One that the engine
refuses is asked again for half as much, three times at most, so an evaluation that ends for want of stack takes 0.39 ms
where it took 0.17. An evaluation nested some 300 levels of `maxDepth` or less looks at nothing, and takes 1% more. Those
that go to the default of 500, in microseconds, the median of six processes on the M1:

| | Before | After |
|---|---:|---:|
| `$f($n - 1) + 1` | 46.7 | 62.6 |
| `[$f($n - 1)]` | 53.4 | 70.0 |
| `[$n][$f($n - 1)]` | 64.7 | 81.2 |
| `{'a': $f($n - 1)}` | 67.4 | 92.5 |
| `[$n, $n]^($f($n - 1))` | 137 | 165 |
| `$sum($f($n - 1))` | 202 | 215 |
| `$map([$n], function($x) { $f($n - 1) })` | 374 | 373 |
| `{'a': 1} ~> \|$\|{'b': $f($n - 1)}\|` | 573 | 601 |

The first expression that a module compiles takes 0.16 ms more on the M1, and 0.5 on the Ryzen, where the stack is measured:
once, by calls that nest to its end or to 1 MiB of it, and one error caught where it ends first.

### A timeout within the read of an array

Sixty items whose getter takes 20 ms, under a timeout of 100: 60 getters ran, and 12 at most do. An
evaluation that reads an array under a timeout takes 2 to 6% more, and nothing more without one.

### Powers

`$power` gave another last digit than `Math.pow` in 178 of 1,829 compound interests and in 9.3% of random pairs, and
`$parseInteger` in 835 of 1,000 texts of 18 letters or more. None differs now. 100,000 powers take 61.1 ms, where they took
60.1.

### Functions and symbols in what describes a schema

`JSON.stringify` calls a function for each value, to refuse what it would leave out: 5.4 ms, and 1.7 before, for a schema of
707 KiB, whose load takes 41.7.

### JSON texts and copies

What writes a value as JSON, copies or compares it called itself for each level, 1,000 of them at most, which a small stack
has no room for: a thread's grows, the engine's does not. A loop with a list of what is open does the same work, and
the writer calls itself for the first 16 levels, as the loop took 8% longer on x86-64 over records of a few objects one
inside another. A text is copied a run at a time, up to what needs an escape. The least of the rounds, in µs on the M1, and
what the Ryzen gains or loses:

| | `format_json` | Ryzen | Indented | Ryzen | `clone_json` | Ryzen | `$string` | Ryzen |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 items | 633 → 493, −22% | −17% | −46% | −60% | 1,433 → 1,114, −22% | −3% | −8% | +1% |
| 200 orders | 39.3 → 29.9, −24% | −12% | −43% | −55% | 68.9 → 44.3, −36% | −24% | −12% | −2% |
| 200,000 floats | 8,864 → 8,547, −4% | −4% | −23% | −25% | −4% | −21% | | |
| as many integers | −4% | −10% | −35% | −42% | −4% | −21% | | |
| 50,000 short texts of three escapes each | 2,153 → 1,382, −36% | −15% | −44% | −48% | −1% | −9% | −31% | +1% |
| 200 texts of 7 KB | 2,909 → 931, −68% | −57% | −68% | −57% | −1% | −2% | −66% | −52% |
| an object of a few fields | 0.287 → 0.251, −13% | −7% | −26% | −32% | −7% | −6% | −1% | −1% |
| a value nested 1,000 levels | 14.4 → 10.3, −28% | −41% | −41% | −5% | 67.8 → 78.4, +16% | +5% | | |

A `Document`'s `to_json`, the compiler and an evaluation are within 1% on the M1; on the Ryzen the compiler takes 1 to 2%
more. The hash of an audit's input is worked out as its text is written, with no text kept: `$sum(items.price)` with an
audit takes 6 to 11% less.

### The evaluation's path

- **The core**: `callgrind` counts, for the benchmark's 18 cases over a value and over a document, 31 of the 36 within 0.6%
  of before; `transform` and the object constructor take 1% less, and the 24 instructions more of `path` over a document
  are the C library's, as it reads the process's memory map. `cargo xtask ab`, twelve rounds over a value, a document and a
  source: the fastest rounds are −1.5 to +1.6%, and the medians −2.6 to +2.8%.
- **WebAssembly**, six rounds: the 54 measures' geometric means are −1.0% over an object, +0.5% over JSON text and −0.5% over a
  document, and the most is +3.4%, `max and min` over a document (22.6 to 23.4 µs), which read +2.1% in another run. `path`,
  an item by its index and the number formats take 6 to 10% less.

Against 0.40.0's package, the geometric means are −5.2, −1.9 and −9.3%, and none takes over 1.9% more. In µs, the median of
six rounds:

| | `evaluate` | | `evaluateJson` | | `evaluateDocument` | |
|---|---:|---:|---:|---:|---:|---:|
| path | 2.45 → 2.10 | −14.3% | 73.1 → 73.1 | +0.0% | 0.65 → 0.50 | −23.1% |
| names over items | 28.8 → 28.6 | −1.0% | 99.5 → 100.0 | +0.5% | 3.68 → 3.46 | −6.0% |
| filter + aggregate | 88.7 → 89.7 | +1.2% | 145.6 → 147.0 | +1.0% | 27.6 → 27.6 | +0.1% |
| group-by | 126.2 → 126.4 | +0.2% | 173.7 → 175.9 | +1.2% | 56.1 → 56.8 | +1.3% |
| sort + map | 295.9 → 269.9 | −8.8% | 344.5 → 316.1 | −8.2% | 232.8 → 205.0 | −11.9% |
| strings | 124.9 → 119.6 | −4.3% | 182.4 → 172.9 | −5.2% | 51.2 → 44.2 | −13.8% |
| regex | 116.0 → 92.4 | −20.4% | 181.9 → 155.8 | −14.4% | 79.5 → 53.6 | −32.6% |
| number formatting | 42.2 → 36.3 | −14.0% | 120.2 → 118.4 | −1.5% | 16.4 → 12.7 | −22.8% |
| object constructor | 152.5 → 154.4 | +1.3% | 277.8 → 281.7 | +1.4% | 87.5 → 88.0 | +0.6% |
| transform | 354.0 → 357.0 | +0.8% | 476.7 → 485.7 | +1.9% | 189.2 → 190.0 | +0.4% |
| recursion | 371.1 → 357.1 | −3.8% | 438.6 → 423.3 | −3.5% | 364.1 → 350.8 | −3.7% |
| shipping rule | 192.6 → 191.7 | −0.4% | 202.6 → 202.1 | −0.2% | 64.5 → 64.7 | +0.3% |
| index into 10,000 items | 3.56 → 3.17 | −11.0% | 2,352 → 2,354 | +0.1% | 0.98 → 0.77 | −21.4% |
| index in a variable | 3.68 → 3.33 | −9.5% | 2,351 → 2,354 | +0.1% | 1.13 → 0.95 | −15.9% |
| regex over a long text | 183.7 → 177.1 | −3.6% | 184.2 → 178.2 | −3.3% | 157.6 → 152.1 | −3.5% |
| distinct items | 178.2 → 176.4 | −1.0% | 163.4 → 162.2 | −0.8% | 16.8 → 16.3 | −3.4% |
| max and min | 67.6 → 67.5 | −0.2% | 126.7 → 126.0 | −0.5% | 23.2 → 23.0 | −0.6% |
| tuples | 157.2 → 156.0 | −0.8% | 215.1 → 212.3 | −1.3% | 97.8 → 96.0 | −1.9% |

## #5: mimalloc 3.7.3

Before is `d4a930aa`, the commit under the item's, with mimalloc 2.3.2 in the Java and Python packages and
3.3.2 in the command; after, all three have 3.7.3.

### The count of native memory

mimalloc 2 counted what it makes writable, an arena or a segment at a time; 3.7 counts what it hands out, by
regions of 64 KiB. In MiB, unless it says otherwise:

| | Before | After |
|---|---:|---:|
| The package loaded in Python: Windows, Linux, macOS | 32, 64, 64 | 1.5, 2.9, 2.9 |
| The library loaded in a JVM: Windows, Linux, macOS | 32, 64, 64 | 1.0, 2.4, 2.4 |
| 200 threads that evaluated once and wait, in Python: Windows, Linux, macOS | 122, 6,658, 6,659 | 80, 82, 94 |
| What the count grew by, beyond what the documents count: 1 MB of text | | 6.9% |
| 22.6 MB, held by one thread and by four | 17%, 12% | 5.1%, 5.3% |
| 183.5 MB | | 5.8% |
| One reading, in Python and in Java | 0.8 µs, 0.3 to 1.9 | 62 µs, 136 to 158 |

A reading is the text that mimalloc writes of all its statistics, which the package parses; Java takes two.
The before of the third row is the count's alone, as each thread took a segment of 32 MiB: the kernel backed
what was written, some 50 MiB in all.

### When freed memory goes back

385 MiB held by documents, dropped, and then nine seconds of one kind of work, on Windows and on the M1:

| The work | Kept of it after 9 s | Half was back after |
|---|---:|---:|
| Documents made, or evaluated against | 0 to 1% | 3.7 to 4.0 s (mimalloc 2: 0.2 to 0.9 s) |
| Evaluations of small JSON texts, a thread for each | 87 to 88% (2: 92 to 96%) | |
| None | 100% | |

It goes back four times `purge_delay` after it was freed (1,000 ms, `MIMALLOC_PURGE_DELAY`), when a thread that
allocates looks, once in 10,000 of its slower allocations; a block of 32 MiB or more goes back at once. With
`MIMALLOC_PURGE_DELAY=25`, half was back in 0.2 s and no evaluation took longer that could be measured; at 0,
which gives each region back as it empties, evaluations that build results of 1,000 items or more took 22 to 62%
longer.

### Large pages on Linux

3.7 maps each arena with `MADV_HUGEPAGE` while its option `allow_thp` is not 0, where 2 asked for them past a
thread's first segments. In WSL 2, whose `transparent_hugepage/enabled` is `madvise`, as Ubuntu's: what the
process grew by, in anonymous memory, as each thread of a pool made documents and closed them, for three seconds;
and what it grew by for each of 200 evaluations that wait, each on a carrier of its own (Java, two runs):

| | 2.3.2 | 3.7.3, which asks | 3.7.3, asking for none |
|---|---:|---:|---:|
| 20 threads, documents of 20 KB of text | 52 to 57 MB | 86 | 36 |
| 20 threads, of 200 KB | 97 to 99 MB | 142 | 94 to 99 |
| 200 threads, of 2 KB | 66 to 71 MB | 225 | 75 to 79 |
| 200 threads, of 20 KB | 169 to 173 MB | 605 | 133 to 136 |
| An evaluation that waits, over a text of 20 bytes | 0.22 MB | 0.71 | 0.24 |
| of 19 KB | 0.42 MB | 2.52 | 0.41 |
| of 97 KB | 0.88 MB | 2.19 | 0.88 |

The documents a second are the same in the three. Where the system backs all memory with large pages (`always`,
imitated by a library that asks for them at every `mmap`), 200 threads of 20 KB held 628 MB with 2.3.2 and 609 with
3.7.3, and an evaluation that waits 2.17, 3.55 and 4.19 MB, and 0.71, 2.52 and 2.19. Under Windows, which has none of
this, the pool of 200 threads held 596 and 586 MB, and an evaluation 0.20 to 0.97 and 0.22 to 0.93.

What they are worth is time, where memory is new to the process. One use of a text in a new Python process, in
milliseconds, medians of five (5.9 MB, 30,000 objects) and of three (91 MB), the three built with aligned code:

| | 2.3.2 | 3.7.3, which asks | 3.7.3, asking for none |
|---|---:|---:|---:|
| 5.9 MB: `$`, back as text | 84.9 | 61.9 | 99.0 |
| `$count(items)` | 7.6 | 7.5 | 8.5 |
| `$sum(items.price)` | 11.3 | 10.2 | 11.6 |
| `items[…].{…}`, objects built | 28.1 | 28.0 | 36.8 |
| a document made | 20.4 | 21.1 | 30.4 |
| 91 MB: `$` | 1,413 | 1,206 | 1,642 |
| `$count(items)` | 117 | 113 | 129 |
| `$sum(items.price)` | 173 | 154 | 182 |
| objects built | 654 | 447 | 556 |
| a document made | 363 | 323 | 499 |

A text of up to 0.6 MB takes the same in the three, and so does one of any size in memory that the process used
before. `$sum(items.price)` over the document of 5.9 MB takes 0.37 to 0.40 ms with 2.3.2 and with 3.7.3 that asks, and
0.42 to 0.49 with 3.7.3 that does not; the other expressions tried over it take the same.

`MIMALLOC_ALLOW_THP=0` and the crate's feature `no_thp` were set aside as they call `prctl` for the whole process,
and the define `MI_NO_THP` as a build may lose it: a build's C objects that are already compiled keep an old define,
as those of the first Linux builds of this item did, whose figures were taken again.

### The evaluation's path

`cargo xtask java-compare ab`, five rounds: 28 cases, each over a document, JSON text, Java objects read once and
Java objects read by each evaluation (112 rows), and threads that evaluate at once; and `python.py ab`, five
rounds of 18 cases. Changes of the time, geometric means and extremes (under Linux, three rounds of `cases` alone, 72 rows):

| | M1 | Ryzen, Windows | Ryzen, Linux |
|---|---:|---:|---:|
| Java, a document | −4.8% (−17.1 to +0.8) | 0.0% (−7.1 to +10.1) | +1.7% (−3.5 to +8.5) |
| Java, JSON text | −4.1% (−10.0 to +1.4) | −6.2% (−14.2 to +5.2) | +4.2% (−3.4 to +11.7) |
| Java, objects read once | −5.1% (−11.0 to +1.3) | −0.5% (−5.3 to +6.0) | −0.6% (−4.1 to +6.9) |
| Java, objects, each time | −0.4% (−4.2 to +2.2) | +1.1% (−1.7 to +5.1) | −1.3% (−7.5 to +7.6) |
| Python, `evaluate` | −4.7% (−11.4 to +1.9) | −0.2% (−2.9 to +3.7) | −1.8% (−8.0 to +2.6) |
| Python, a document | −3.7% (−12.7 to +2.4) | −1.3% (−4.3 to +3.3) | +1.6% (−2.0 to +14.0) |

The Ryzen's columns tell where the linker put the code, not what the allocator does:
[below](#where-the-code-lies-on-zen-2).

On the M1 the two rows marked slower were the evaluations a second of one thread and of two over 9.5 KB of JSON
text, −7.8% and −5.1%, where four threads, eight and 1,000 virtual ones made 1.3 to 2.0% more. It is a draw that
a thread keeps for its life, as in the rows of one thread before (it depends on where its memory lies): threads
that evaluate the same text one after another stay each at its own rate, from 45,300 to 48,200 a second with 2.3.2, and
near 48,300 or near 44,400 with 3.7.3 (24 new JVMs of two threads: 2.0% fewer in the mean). Over 160 threads the mean
is 1.5% lower with 3.7.3, and over 60 threads that had evaluated a text of 1 MB before, as those of a server have, 0.6%
higher; four at once, 0.8% higher.

On the Ryzen under Windows, threads over JSON text made 9.1% more evaluations a second with one, 8.8, 8.7 and 7.6% with
two, four and eight, and 2.0% with sixteen and with 1,000 virtual ones; over Java objects, the same.

Under Linux, 1.7 to 3.2% fewer over JSON text, and over Java objects the same (−0.7 to +2.1%).

### Where the code lies, on Zen 2

A library with each allocator, as it comes and with every function and block aligned
(`-C llvm-args=-align-all-functions=6 -C llvm-args=-align-all-nofallthru-blocks=5`), over the 18 cases of
`benches/cases.json` from Java, two JVMs of each. The geometric means, against 2.3.2 as it comes:

| | 2.3.2, aligned | 3.7.3 | 3.7.3, aligned |
|---|---:|---:|---:|
| Linux, JSON text | −3.1% | +4.2% | −2.8% |
| Linux, a document | −1.1% | +1.6% | −1.2% |
| Windows, JSON text | −4.8% | −6.2% | −7.2% |
| Windows, a document | −3.1% | −0.3% | −2.4% |

Aligned, the two are within 1% of one another, but for JSON text under Windows, where 3.7.3 takes 2.5% less. As
they come, one of them is slow in each system, and not the same one. The rows that move the most, under Linux over
JSON text, in microseconds:

| | 2.3.2 | 2.3.2, aligned | 3.7.3 | 3.7.3, aligned |
|---|---:|---:|---:|---:|
| `customer.name` | 40.7 | 40.9 | 40.9 | 40.5 |
| `$sum(items.quantity)` | 63.6 | 61.1 | 72.1 | 60.3 |
| number formatting | 82.9 | 78.9 | 91.7 | 78.5 |
| max and min | 88.3 | 83.3 | 97.5 | 84.1 |
| regex over a long text | 200.2 | 219.9 | 230.7 | 207.0 |

`perf stat` says why. An evaluation of `number formatting` runs as many instructions with either as they come, 0.95 to
1.04 million, and misses the data caches, the TLB and the branch predictor as little; but 55% of its operations come
from the processor's cache of decoded ones with 2.3.2, and 25% with 3.7.3 (event `0xaa`), where the others are decoded
again. `MIMALLOC_ALLOW_THP=1` changes none of it. The wheel shows it too: `$count($distinct(items))` over a document
takes 13.2 µs with 2.3.2 and 15.0 with 3.7.3, and 13.2 and 13.3 with the code aligned. #27 of the plan is about the
packages' builds.

`$count(items)` and `items[0].name` over a document of 1,000 items, half a microsecond each, take 5 to 10% more with 3.7.3
aligned too, some 40 ns, from Java and not from Python, where the first takes 565 to 579 ns, and 575 to 589 with 2.3.2.
An evaluation runs the same 4,600 instructions with both; 30 to 40 more of its branches are not in the predictor's first
table (`bp_l2_btb_correct`, 154 to 164 and 184 to 204), at some five cycles each, which is what it takes more, among all
that a JVM runs. On the M1 the same rows take 6 to 17% less.

### The allocator alone

`cargo xtask ab . . --b-allocator mimalloc`, five rounds: the time that a program with mimalloc 3.7.3 takes, against
the same one with its system's allocator, on the M1 and on the Ryzen.

| `evaluate` | macOS, M1 | Windows | glibc | musl |
|---|---:|---:|---:|---:|
| path | −29.5% | −42.3% | −0.7% | −47.7% |
| names over items | −27.3% | −35.5% | −20.8% | −64.9% |
| filter + aggregate | −13.8% | −26.3% | −7.3% | −43.5% |
| group-by | −11.6% | −17.2% | −4.7% | −57.4% |
| sort + map | −17.0% | −33.0% | −10.5% | −46.5% |
| strings | −20.6% | −38.5% | −15.8% | −45.5% |
| regex | −19.6% | −30.5% | −3.9% | −38.6% |
| number formatting | −19.3% | −25.0% | −9.3% | −31.5% |
| object constructor | −22.4% | −45.3% | −30.4% | −70.1% |
| transform | −25.3% | −50.6% | −32.1% | −71.1% |
| recursion | −0.9% | −1.8% | −0.6% | +0.7% |
| shipping rule | −12.4% | −22.9% | −9.1% | −37.5% |
| index into 10,000 items | −33.8% | −44.9% | −7.5% | −57.2% |
| index in a variable | −32.4% | −40.4% | −5.7% | −51.4% |
| regex over a long text | +2.1% | −7.8% | −3.3% | −12.2% |
| distinct items | −23.5% | −36.1% | −27.3% | −65.5% |
| max and min | −10.9% | −12.4% | −12.2% | −18.7% |
| tuples | −12.0% | −16.9% | −10.8% | −62.3% |
| 2,000 rules in a row | −24.5% | −32.9% | −2.9% | −80.8% |
| 2,000 rules in turn | −20.6% | −31.0% | −10.2% | −80.3% |
| Geometric mean | −19.3% | −30.7% | −11.8% | −53.6% |

The performance page had this from 0.17, on fewer cases: 17 to 52% less on Windows, 28 to 67 on musl and 3 to 20 on ten
cases of twelve on glibc; and from 0.40 on the M1, 3 to 26% on four cases.

### Size

| Bytes: Windows, x86-64 | Before | After |
|---|---:|---:|
| The JAR with its one library | 2,107,962 | 2,206,836 |
| The wheel | 1,508,720 | 1,598,001 |
| The command | 6,960,640 | 7,161,344 |
| Linux, x86-64: the wheel | 1,618,556 | 1,711,048 |

### What ran where

| | Java suite | Python suite | C API's tests |
|---|---|---|---|
| Windows, x86-64 | 12 full runs of 12 | passes | pass |
| Linux x86-64, glibc and musl | 6 of 6 and 6 of 6 | passes on glibc | pass |
| Linux ARM64, glibc and musl, in containers of the M1 | 6 of 6 and 3 of 3, but for one test | passes on both | pass on both |
| macOS, ARM64 | 3 of 3 | passes | pass |
| macOS, x86-64, by Rosetta | | | pass |

With ten more runs of the Python tests that load the module on a thread that ends, on each system but ARM64's Linux, and
2,000 children of `fork` that allocate and end. The test left out on ARM64 converts five million objects on two
threads, and holds 3.1 GB with either mimalloc, more than the containers' machine has. The `manylinux_2_28` image
builds the library, which needs glibc 2.28 at most, as before.

## #4: the load of a schema, and a host function written in Rust

`cargo xtask ab --mode schema`, and the cases of `hostFunctions` in `benches/cases.json`, which its other modes
run. All on the M1; the times are the medians of ten rounds, and the instructions those of one load or evaluation,
the difference of many and of few by `/usr/bin/time -l`. "Now" is `a0eb93de`, the commit under the item's.

### The schemas it loads

| | KB | Values | Instructions | Time | What 0.40 had found in its like |
|---|---:|---:|---:|---:|---|
| 2,000 definitions, each of eight plain fields and three that lead to others, all in one cycle | 1,664 | 96,203 | 427 M | 32.9 ms | #61's walk, in FHIR's schema (#81) |
| 300 branches of one `oneOf`, each a shared part and 30 fields of its own | 703 | 40,080 | 374 M | 26.2 ms | fields multiplied by branches (#72) |
| 100 documents in five folders, each leading to two of the next | 331 | 18,863 | 212 M | 13.8 ms | the schema read again for each document given (#61) |

A load reads the schema and its documents, already parsed, by `SchemaLoader::load_asking`, as the command and the
language server do, and drops what it gives. The copies of the documents that it is given are made before the clock
starts. Where every branch has typed other fields, or a pattern of its own, the load is another one: 1.5 G
instructions, and the schema simplified; so one branch in a hundred has each.

### What the loads show

| Time, B against A | 2,000 definitions | 300 branches | 100 documents |
|---|---:|---:|---:|
| Now against itself | +0.4% | −0.1% | −0.1% |
| 0.40 #61's walk put back, against now | +22.2% | +9.3% | +2.9% |
| `1b494675` against `a164b735`, the two sides of 0.40 #81 | −17.7% | −8.8% | −0.9% |
| Now against 0.40.0 | +0.1% | +0.7% | +1.5% |

| Instructions, against now | 2,000 definitions | 300 branches | 100 documents |
|---|---:|---:|---:|
| The walk put back | +24.3% | +10.1% | +0.4% |
| `a164b735` | +24.4% | +9.9% | +0.6% |
| 0.40.0 | −0.1% | +0.4% | +0.3% |
| 0.39.0 | −0.7% | 14 times as many | +116.2% |

The walk is put back by the `while` of `load_asking` made a `loop` again. In FHIR's schema it had cost 15% of the
command's time, which reads the text and evaluates too. The 300 branches took 484 ms and 1.1 GB in 0.39.0, and take 26 ms
and 92 MB, the whole process.

### A host function's call

A function is called for each of the workload's 200 items, but for the long list, 10,000 texts given at once.

| Time, B against A | A number | A text | An object | A long list | A function, called back |
|---|---:|---:|---:|---:|---:|
| Now against itself, `evaluate` | −0.0% | +1.8% | +0.9% | +0.7% | +1.0% |
| #15's first version put back, `evaluate` | +15.0% | +10.6% | +2.8% | +0.8% | +3.4% |
| the same, `document` | +15.5% | +14.1% | +4.5% | +0.7% | +5.5% |
| This item against 0.40.0, `evaluate` | −7.1% | −6.7% | −2.1% | −0.8% | +1.5% |
| the same, `document` | −7.1% | −6.7% | −3.3% | −3.0% | +1.9% |
| the same, `source` | −5.0% | −5.7% | −0.3% | −2.1% | −0.5% |

| Instructions, against 0.40.0, `evaluate` | A number | A text | An object | A long list | A function, called back |
|---|---:|---:|---:|---:|---:|
| After #11 | +0.5% | +0.3% | +0.1% | +0.1% | −0.4% |
| After #12 | −0.3% | −0.3% | +0.1% | +0.3% | −0.7% |
| After #15 | −3.8% | −3.1% | −0.4% | +0.1% | −0.1% |
| After #13 | −4.9% | −3.7% | −0.6% | −0.3% | +1.0% |
| Now | −4.8% | −3.6% | −0.8% | −0.3% | +1.1% |
| This item | −4.9% | −3.5% | −0.6% | −0.1% | −0.6% |

**Found by it.** #13 had each argument of a function called back converted whole or refused, by a `collect` into a
`Result`, which does not know how many there are and makes room for four: 48 instructions more for each call back. With
room for as many as there are it takes 68 fewer. The 25 rows of the workload against the commit under this one, ten
rounds: −1.8 to +0.9% over a value and −2.1 to +0.5% over a document, the call back's −1.8 and −1.3%.

**On Windows**, with the system's allocator, `cargo xtask ab` reads that case at 106 to 109 µs in 0.40.0, at 226 to 237
before the correction and at 151 to 159 with it, alone or after other cases; started by hand, the same programs read 106 to
116 in most runs, and 150 to 158 in some. It is the heap, which gives a process one of two speeds, as in 0.32 and 0.35:
a call back allocates five blocks in each, and what differs is the size of two: one has 64 bytes since 0.41, where it
had 80, and the other 24, but 96 before the correction. With `mimalloc` in the three they take 78, 81 and 79 µs. A
row that jumps on Windows is to be compared with `mimalloc` on both sides before it is followed.

## #16: how a schema is read

"Before" is `f2574c8e`, the commit under the item's. The loads are those of `cargo xtask ab --mode schema` (#4), and
the times the medians of ten rounds on the M1.

### What reading it right cost, and what paid for it

| Time, against before | 2,000 definitions | 300 branches | 100 documents |
|---|---:|---:|---:|
| The first version that gave no false warning | +11.7% | +6.0% | +14.2% |
| The item | −28.8% | −14.4% | −30.9% |
| The item, ms | 32.3 → 23.0 | 26.1 → 22.3 | 13.8 → 9.56 |

The first version asked each schema for more keywords, those that tell whether it has conditions or tests, and `perf`
showed what every load had always paid for that. On the Ryzen under Linux, before the item, the hash of a keyword's name
and the look into the map took 37% of the time with 2,000 definitions and 44% with 100 documents (`hash_one`,
`Hasher::write` and `IndexMap::get_index_of`): a load asks each schema for some forty keywords, and it has two or three.
`keyword_of` compares the name with each keyword where there are up to 12, in 3 to 5% of the time, and hashes it only
where there are more.

| On the Ryzen, Linux | Instructions of a load | Time | The peak of memory |
|---|---:|---:|---:|
| 2,000 definitions | 461 → 270 M, −41.5% | 55.6 → 42.2 ms, −24.1% | +0.8% |
| 300 branches | 377 → 271 M, −28.1% | 45.4 → 45.6 ms, +0.3% | +2.5% |
| 100 documents | 232 → 137 M, −41.0% | 22.5 → 15.9 ms, −29.3% | +0.7% |

The branches take as long there with a quarter fewer instructions: that load waits for memory, 70 MB of it.

### The WebAssembly package

The reader grew, and the module with it: 833,032 bytes gzipped, over the 819,200 that the package allows itself, where it
had 811,728. `jlens-schema` alone at `opt-level = "z"`, in place of the package's `"s"`, gives 808,976. In Node.js on the
M1, the medians of five rounds, each module in a process of its own:

| | Before, `"s"` | `"s"` | `"z"`, as it is |
|---|---:|---:|---:|
| Loading 2,000 definitions | 69.6 ms | −23.0% | −10.7% |
| Loading 300 branches | 54.7 ms | −21.6% | −10.3% |
| Loading 60 definitions | 2.03 ms | −23.2% | −10.6% |
| A diagnosis | 45 µs | 0.0% | +13.0% |
| A completion | 56 µs | +0.6% | +11.7% |
| A hover | 50 µs | −0.0% | +11.7% |
| The fields that an expression reads | 844 µs | −0.1% | +10.8% |
| Inferring from 300 samples | 1.11 ms | +0.6% | +10.5% |

On the Ryzen `"z"` takes 18 to 21% longer than `"s"` for a load, and 7 to 14% for the rest. An evaluation runs none of it:
the 84 rows of the workload, eight rounds, read −1.7 to +1.9% by their medians, +0.1 to +0.3% in the geometric mean of
each of the three ways to give the input, and −0.1 to +0.1% by the fastest rounds.

### That it grows with the schema

What waits beside a place is copied where a condition speaks of every field, or a definition of every place that refers
to it. So 70 forms of schema were doubled until their load took 0.7 s: conditions beside fields, beside patterns,
beside one another and one in another, beside references to one definition and to many. Each grows in proportion to
the schema, or ends at the budget. Four of them are among those that `tests/references.rs` holds to a time
(`SIDE_BY_SIDE`).

### The fields that the schemas only name (0.41.1 #3)

Beside an `unevaluatedProperties`, the reader looks for the schemas of the value that give each field which others only name.
On the M1, against the commit before the item, the loads of `cargo xtask ab --mode schema` take −3.8% (2,000 definitions),
−1.0% (300 branches) and −3.8% (100 documents). 82 schemas of SchemaStore, among them the 26 that have the keyword, take 2.2%
less than in 0.41.0 in the geometric mean, and none takes longer. The four forms that `benches/growth.json` gained take no
more than about twice as long for twice the input. At 16,000, three take within 4% of 0.41.0's time, and the other 11% more,
72.3 ms for 65.4: each `then` of it gives a field of a closed object, whose shape is now told.

**In WebAssembly the frame of a level decides how often the engine is asked for room.** `jlens_core::stack` asks it, through
JavaScript, each time the module's stack is 32 KiB deeper than where the call began, and V8 takes some 10 µs to answer. The
function that reads a schema and calls itself for those inside had a frame of 4,640 bytes. The first version of the item read
the same schemas as fast natively, and through the package some small ones took 10 to 24% longer. It had taken the loader out of
the package's own code, to stay within the module's budget, and the 2.4 KB of its frame then counted in the 32 KiB, which the
sixth level of schemas went past. What a level does not need further down is now in functions of its own, and two results are
handed on where they are, in place of taken apart and made again, which alone had taken 1,300 bytes:

| | `88ac0038` | The first version | The item |
|---|---:|---:|---:|
| The frame of a level, bytes | 4,640 | 4,624 | 2,256 |
| The times that the engine is asked, over SchemaStore's 1,084 schemas | 44,574 | 45,162 | 12,528 |
| The same, for `partial-cibuildwheel.json` | 33 | 120 | 2 |
| Its load in Node.js, on the Ryzen | 3.67 ms | 23% more | 11% less |

Through the package the 82 schemas take 1.2% less than before in the mean, on the M1, from 15% less to 7% more. The module has
835 KiB, one less.

## #17: types and `uses`

"Before" is `fb3a1933`, the commit under the item's. Both are in one program, which asks each in turn for some 4 ms, on
the M1; the times are the medians of eleven rounds, in microseconds. The load of a schema and the evaluation run none of
what changed; the analysis of what an expression reads, made once for it, asks one thing more of the first step of a
path.

### What the service answers

| Warnings about | Before | After | |
|---|---:|---:|---:|
| `customer.login`, of the store's order | 1.29 | 1.37 | +6.4% |
| `$count(items) > 2` | 2.45 | 2.50 | +2.3% |
| `$sum(items[unitPrice > $minimum].($rate(type) * unitPrice * quantity))` | 5.91 | 6.24 | +5.6% |
| Three mistakes in one expression | 18.4 | 18.9 | +2.2% |
| The shipping rule of the documentation | 36.8 | 38.6 | +5.1% |
| `items ~> \|$\|{'total': unitPrice * quantity}, ['tax']\|` | 5.43 | 3.64 | −32.9% |
| `items.*` | 1.66 | 1.48 | −11.0% |
| `jobs.*.steps.*`, of a GitHub workflow | 3.50 | 3.33 | −4.8% |
| `components.*`, of CycloneDX 1.6 | 3.79 | 3.63 | −4.2% |
| `metadata.**`, of the same | 320 | 131 | −58.9% |
| `compilerOptions.*`, of a `tsconfig.json`, some 130 fields | 13.3 | 17.1 | +28.2% |

The transform took more before for two warnings, both false. `*` puts what the arrays among 130 values hold beside the
values now, which it did not read. A completion takes from 4.4% less to 3.1% more, and an inference from 50 samples as
long as before.

`uses` takes as long as before where it tells the same (−5.1 to +3.2%), and longer by what it did not tell:

| `uses` of | Before | Paths | After | Paths |
|---|---:|---:|---:|---:|
| `jobs.*.steps.*`, of a GitHub workflow | 0.48 | 2 | 67 | 121 |
| `$`, of the same | 87 | 161 | 213 | 330 |
| `services.*.ports`, of a Compose file | 0.61 | 2 | 459 | 663 |
| `$`, of the same | 6.4 | 17 | 777 | 1,077 |
| `components.*`, of CycloneDX 1.6 | 526 | 813 | 769 | 1,015 |
| `$`, of an Azure pipeline | 87,788 | 59,409 | 95,959 | 59,618 |

The services of a Compose file are an object whose fields only a pattern describes: before, the answer said that they
were not known, and nothing of what is in them.

### That it grows with the schema

The first version gave `*` one more walk over the values, and showed that it was quadratic already: each shape was looked
for among all those found, and so by each union of two values. `Gathered` looks for one among up to 128, and in a set
past that, and a wildcard gathers all its values at once. With 1,600 fields, patterns or alternatives, in microseconds,
the fastest of five:

| 1,600 of them | Before | After |
|---|---:|---:|
| Warnings about `x.*`, fields | 1,450 | 235 |
| Warnings about `x.**`, fields | 1,258 | 209 |
| Warnings about `$map(x.*, …)`, fields | 1,806 | 344 |
| Warnings about `x.*`, patterns | 904 | 146 |
| Warnings about `x.*`, alternatives of an `anyOf` | 915 | 155 |
| A completion after `x.*.`, fields | 2,088 | 352 |
| A completion after `x.**.`, fields | 2,979 | 874 |

From 400 to 1,600 each takes about four times as long now, and `uses` too: 211 to 872 for patterns, and 299 to 1,298 for
the positions of a tuple. With 100, `$map(x.*, …)` takes 22 where it took 19, and the others as long as before or less.
What stays quadratic is `Ty::fields`, which completion and the names that `W0201` suggests read, in the number of
shapes that a value may have, and `members`, which follows a `$ref` to many of them; both are #19's.

### The WebAssembly package

The item took the module from 790 to 799 KiB of its 800 at first. By the sizes of the functions, nearly all of it was the
sorts that `collect` into a `BTreeMap` or a `BTreeSet` brings with it, one for each type of what is collected. With the
maps filled by one `insert` for each entry, a set of types as the bits of a number, and the few types of a value put in
order by `in_order`, it is at 791.

## #28: what some of the values have

"Before" is `f31fa3b7`, the commit under the item's. Both are in one program, which asks each in turn, on the M1; the
times are the medians of eleven rounds, in microseconds.

### What the service answers

| | Before | After | | Offered or listed |
|---|---:|---:|---:|---:|
| A completion after `items.`, of the store's order | 4.87 | 5.05 | +3.8% | 6 |
| After `customer.lo` | 1.94 | 2.00 | +3.4% | 1 |
| After `items[type = ` | 22.5 | 22.7 | +1.2% | 78 |
| After `jobs.*.steps.`, of a GitHub workflow | 8.27 | 8.56 | +3.5% | 16 |
| After `compilerOptions.`, of a `tsconfig.json` | 56.0 | 57.0 | +1.8% | 127 |
| After `compilerOptions.str` | 7.55 | 7.52 | −0.3% | 7 |
| A hover over `items.unitPrice` | 2.20 | 2.35 | +6.6% | |
| Warnings about `$count(items) > 2` | 2.58 | 2.51 | −2.8% | |
| The list of the fields of a `tsconfig.json` | 317 | 331 | +4.6% | 347 |
| `uses` of `$`, of a GitHub workflow | 211 | 225 | +6.6% | 330 |

Where a schema tells more than before, an answer takes the longer:

| | Before | Offered | After | Offered |
|---|---:|---:|---:|---:|
| A completion after `components.`, of Zarf | 1.29 | 0 | 13.0 | 23 |
| After `components.manifests.`, of the same | 1.66 | 0 | 8.56 | 12 |
| After `action.`, of a manifest of Chrome | 1.24 | 0 | 2.95 | 3 |
| After `contexts.`, of Contextive's glossary | 1.25 | 0 | 4.17 | 4 |
| After `env.*.`, of tox | 91.4 | 62 | 119 | 62 |
| The list of the fields, of Zarf | 5.31 | 11 | 771 | 756 |
| The same, of tox | 4,066 | 2,868 | 4,499 | 3,044 |
| The schema written back, of Zarf | 2.77 | | 470 | |

The first version looked at each field of a value once for what is known and once for what some of the values have, and a
completion that filters 127 fields by `str` took 95% longer. `Ty::fields` gives both in one walk, and a name that the text
rules out is left before anything else is asked of it. The shortest answers pay the most of it in proportion: the list of the
store's 12 fields takes 7.27 µs, where it took 6.42, and `uses` of its `items.*` 3.35, where it took 2.95.

### The load

| | Before | After | |
|---|---:|---:|---:|
| 2,000 definitions, `cargo xtask ab --mode schema` | 23.2 ms | 24.2 ms | +4.3% |
| 300 branches, the same | 22.1 ms | 26.3 ms | +18.8% |
| 100 documents, the same | 9.58 ms | 9.74 ms | +1.6% |
| A GitHub workflow | 747 | 760 | +1.8% |
| `tsconfig.json` | 780 | 799 | +2.5% |
| tox | 5,067 | 5,160 | +1.9% |
| Zarf | 892 | 939 | +5.3% |
| Contextive's glossary | 16.6 | 17.6 | +6.4% |

The 300 branches each list 30 fields that no other lists, so that each of the 9,000 is a field of some of the objects,
and keeps now what its branch says of it: 26.3 ms is what 0.40.0 took. The first version took 37% more: it numbered each
of these shapes to find those said twice, and went over what waits beside each field by the general way. A list of up to
16 is compared as it is, and one whose shapes tell their own values alone is kept whole. The first three, measured again
once the corrections below were made: +4.8%, +16.6% and +1.7%.

### Many branches and many fields

On the Ryzen, against 0.40.0, the fastest of five, in milliseconds. A value is one of as many branches, each with a
`const` for `kind` and a field of its own, beside one that takes anything ("of some") or not ("of all"), or an object
of as many fields:

| | 1,000 | 4,000 | 16,000 |
|---|---:|---:|---:|
| A completion after `x.`, of some | 1.24 | 5.08 | 30.4 |
| A hover over `x.kind`, of some | 1.35 | 5.44 | 28.3 |
| Warnings about `x.kind = 1 and x.nope = 2`, of some | 0.82 | 3.29 | 17.3 |
| The list of the fields, of some | 5.94 | 59.5 | 712 |
| The same, of all: 0.40.0 | 3.78 | 33.6 | 321 |
| of all: now | 2.03 | 7.77 | 39.6 |
| The same, of an object's fields: 0.40.0 | 3.98 | 33.9 | 314 |
| of an object's fields: now | 1.94 | 7.90 | 37.6 |

The list looked for each name among all those found, and for each field among all the shapes: a set has the names now,
and past 32 shapes a map has those that list each. What still grows with the square is the values of an enumeration
gathered from many shapes, each looked for among all those found: of some, by the list (`Use::of`); of all, by the load,
where 0.40.0 took as long (712 ms with 16,000 branches, 754 now), and by the warnings (705 ms). They are #19's.

### What is written back, read again and again

The fuzz target of the reader found a schema that took twice the bytes each time that what was written back was read: from 451
bytes to 70 KB in eight turns. A definition that tells no type of its own was copied into the places that refer to it, its own
places among them. A copy goes now into a place that has a type alone, and two at most one in another; deeper, the place keeps
the reference.

Random schemas of the same generator, 22.4 million in eight minutes on the M1, written back and read until what is written is
the same twice, by the turns that they take:

| | 1 | 2 | 3 | 4 | 5 to 7 | More than 8 |
|---|---:|---:|---:|---:|---:|---:|
| Before #28 | 21,788,141 | 636,240 | 6,454 | 274 | 14 | 0 |
| Now | 21,547,702 | 872,476 | 10,637 | 300 | 7 | 1 |

The last one goes from one form to another of the same length and back. None is longer at each turn. Names were, before #28 too:
that of a definition, made from one that was taken, had a `'` more each time.

Of SchemaStore's 1,084 schemas 1,005 take one turn (1,011 before), 74 two, and five, the versions of Kestra's, six or seven
(five or six before): what a load may copy grows with the schema that it reads, so that more of their definitions are copied
each time, from 2.5 MB to 5.4.

### The WebAssembly package

791 KiB before, and 800.5 at the end, 491 bytes over the package's 800. Two stable sorts of `jlens-core`, of the
diagnostics and of the places of the fields, were 2.2 KiB of it, compressed: the standard sort is compiled whole for
each type that it sorts. One of integers, the keys with the place of each, serves both (`sorted`), as #17's does in
`jlens-schema`. So are the standard maps: the reader's sets and maps that differed in the type of their keys alone, a
pointer or a number, share one now, 1.1 KiB less. The module is at 799: 818,782 bytes compiled on Windows and 818,598 on
Linux, of the 819,200. Compiling an expression takes −1.2 to +0.6%, and the places of its fields +0.4 to +2.7%.

The budget is 840 KiB from here on. 602 bytes were left of the 800, and the audits (#18) and the findings after them add
to the core. The plan has taken some 38 KiB out of the module for what it put in: a matcher that was there four times (#13),
`jlens-schema` optimized for its size (#16), and the sorts and the maps above. What is left to take is little, or costs time
at each build: `wasm-opt --converge`, 7 KiB for 41 s.

In Node.js on the M1, the medians, each module in a process of its own:

| | 0.40.0 | Before | After |
|---|---:|---:|---:|
| Loading 2,000 definitions | 66.3 ms | 63.0 | 63.1 |
| Loading 300 branches | 50.5 ms | 49.2 | 53.6 |
| Loading 60 definitions | 1.94 ms | 1.83 | 1.84 |
| A diagnosis | 44 µs | 51 | 54 |
| A completion | 57 µs | 63 | 66 |
| A hover | 50 µs | 56 | 62 |
| The list of the fields | 875 µs | 934 | 1,018 |
| Inferring from 300 samples | 1.09 ms | 1.23 | 1.23 |

### What the properties took to find what they found

In a release build their cases take a ninth of the time of a debug one, and 14 processes, each with a seed of its own,
run 4.2 million of `what_a_load_says_holds` in two and a half minutes on the Ryzen. #16 passed a million. So run, 4 of
the 14 processes fail over its code, after 45,000 to 160,000 cases of their own; eight schemas of seven causes, each a
false warning, are among the cases kept (`read_wrongly`), and all 4.2 million pass. The two properties of this item
pass 2.8 million each. They, and `references_between_documents_never_hang`, found four faults of its own that a run of
100,000 cases does not meet:

| | Once in |
|---|---:|
| The items of a tuple listed what its positions tell in another order each time that a schema was written and read | 90,000 |
| A value that is no array kept items, by what some of them are | 700,000 |
| A definition that refers to itself for the same value lost what it could not tell, unsaid | 1,400,000 |
| `**` read the items of a value that is no array | 2,100,000 |

Then 28 million on the M1, in seven processes of four million cases each, again after each round of corrections until all
pass. Seven more causes of a false warning, each met once in 0.1 to 28 million cases; the code before #28 has all but the
second:

- What `unevaluatedItems` says was not said of a position that one branch alone gives, where another gives all the items.
- A name that a definition gives `false`, where its other fields have a type, was read as one of these.
- What a definition says of the items of some arrays alone was taken for all of them, beside a position that one branch gives.
- The positions of a branch that says that its values are those of a definition, and no `type`, were left out of a union with
  `null`.
- Of two unions with a definition that says nothing of arrays, what one tells of the items was taken for the arrays that the
  other gives.
- What `additionalProperties` says was not said of a field that a branch or a definition gives, where another schema closes the
  object by `unevaluatedProperties`.
- What a definition says of its fields, of its other fields and of its items was left out unsaid where only its types and the
  names of its fields are at hand: where it refers to a definition that tells no type, as a recursive one may, or any past the
  budget. Each round showed one more form of it, two in 28 million cases at most. One of ten schemas drawn has it since
  (`around`): that showed two forms more within seconds, and then nothing in 28 million.

A failing case takes minutes to be made smaller, which looks like a hang: `PROPTEST_MAX_SHRINK_ITERS=30000` bounds it.

SchemaStore has documents that are valid for its schemas, 2,740 that could be read. In 2,335 the tests' own reading of
the schema finds nothing that it does not tell of. What a load says holds in all of these but one, which has a field
that its schema does not list, and all that they have is offered, by the schema and by the same written back.

## #18: audits

"Before" is `a19256be`, the commit under the item's. Both are in one program, on the M1, which asks each in turn; the times
are the medians of 60 rounds, and the memory is what its allocator gave at the most.

### What an audit takes

| | Memory, before | After | Its JSON, before | After |
|---|---:|---:|---:|---:|
| The shipping rule, at `decisions` | 0.1 MB | 0.1 MB | 6.6 KB | 6.6 KB |
| The same, at `full` | 0.4 MB | 0.4 MB | 52 KB | 52 KB |
| 40 rules over 100 lines, at `decisions` | 1.7 MB | 1.4 MB | 158 KB | 158 KB |
| 4 rules over 100 lines, at `full` | 14.2 MB | 11.7 MB | 1.55 MB | 1.55 MB |
| A filter by a function, 480 lines of four fields, at `full` | 118 MB | 68 MB | 6.28 MB | 6.28 MB |
| The same, lines of ten fields | 113 MB | 80 MB | 9.36 MB | 7.40 MB, cut |
| 200 comparisons with an input of 290 KB, at `decisions` | 213 MB | 31 MB | 58.5 MB | 8.25 MB, cut |
| 1,000 of them | 1,062 MB | 34 MB | 292 MB | 8.59 MB, cut |
| 10,000 nodes over the same input, at `decisions` | over 3 GB | 50 MB | | 11.1 MB, cut |
| The same, at `full` | over 3 GB | 89 MB | | 12.7 MB, cut |

The program stops at 3 GiB. By the command line, `--explain` of the 1,000 comparisons took 1,829 MB and wrote 292 MB of
text, and takes 63 MB and writes 8.5. What the limit does not reach takes less memory too, as a list and an object are
made with room for what they will hold.

The largest audits found, of 10,000 nodes that each capture as much as they may, take 165 MB of memory, over lists of short
texts, and 20 MB of JSON, over lists of texts of 200 characters; 37 MB when these are all quotes, as an escaped character
counts as one byte, as it does in the size of a result. The first version let more through, by two counts: a text of one
character, or the `"…"` in the place of a value too deep, takes 72 bytes of memory and counted a few or none, so that the
last line of the table took 308 MB, and each value counts 8 at the least since; and a number counted 8 whatever its digits,
which let 31 MB of JSON through.

### The time it takes

In microseconds, with the time to drop it:

| | Not audited | Before | After | | Its JSON, after | The text, after |
|---|---:|---:|---:|---:|---:|---:|
| The shipping rule, at `decisions` | 4.2 | 30.5 | 28.1 | −8.1% | 6.4 | 5.9 |
| The same, at `full` | 4.2 | 275 | 205 | −25.4% | 64.2 | 9.2 |
| 40 rules over 100 lines, at `decisions` | 525 | 3,788 | 3,487 | −8.0% | 198 | 152 |
| 4 rules over 100 lines, at `full` | 66.0 | 8,723 | 6,545 | −25.0% | 2,113 | 211 |
| A filter by a function, 100 lines, at `decisions` | 33.8 | 297 | 286 | −3.6% | 52.3 | 42.3 |
| The same, at `full` | 34.0 | 11,924 | 10,392 | −12.8% | 2,991 | 53.2 |
| 200 comparisons with an input of 290 KB | 14.9 | 143,624 | 12,519 | −91.3% | 5,572 | 8,320 |

Of what is not cut, the JSON takes from 1.1% less to 0.9% more time than before, but for the 480 lines of four fields at
`full`, 12% less, as their tree takes less memory; and the text of the explanation from 1.5% less to 1.9% more. Counting
cost 1 to 3% at `full`; a short text taken as it is, without the walk that finds its first 200 characters, and the lists and
the objects made with their room, gave the rest back and more.

A number's bytes are counted by the writer that writes it later. Counted by `number_len`, which formats it as JavaScript
does for the size of a result, an audit of many decimals took 5% more time, and the text of its explanation, whose source
had not changed, 6 to 13% more, with every function aligned too: one more use of that code changed what the compiler made
of the others.

### The evaluation's path, and compiling

`cargo xtask ab a19256be .`, six rounds: of the 25 cases of an evaluation that is not audited, 24 take from 2.3% less to
2.2% more, and one that spread more in its rounds 10.8% less (2.0% by its fastest), which is their noise: what runs with no
tracer did not change.

The lexer now looks for white space inside each literal. Compiling, in microseconds:

| | Before | After | |
|---|---:|---:|---:|
| The shipping rule, 1.4 KB | 18.5 | 18.5 | −0.2% |
| 40 conditions with texts, 2.9 KB | 85.0 | 85.8 | +0.9% |
| 2,000 texts with white space, 50 KB | 390 | 414 | +6.2% |
| A text of 1 MB | 2,054 | 2,523 | +22.9% |

### The WebAssembly package

`evaluateWithAudit`, in microseconds, in Node.js 24.23, the medians of ten processes of each:

| | Before | After | |
|---|---:|---:|---:|
| The shipping rule, at `decisions` | 181 | 141 | −22.1% |
| The same, at `full` | 1,254 | 911 | −27.3% |
| One comparison, an input of 100 lines | 170 | 168 | −1.6% |
| A filter over 100 lines, at `decisions` | 403 | 396 | −1.5% |
| The same, at `full` | 7,073 | 5,451 | −22.9% |

The tree is written as JSON text from where it is, and no longer copied into a `serde_json::Value` first. What a large result
takes, one that is all quotes and backslashes (`$string` of its own result, again and again), with the module's memory at its peak:

| The result | Before | After |
|---|---:|---:|
| 8.4 MB | 383 ms, 368 MiB | 319 ms, 95 MiB |
| 34 MB | 1,522 ms, 1,456 MiB | 843 ms, 303 MiB |
| 134 MB | `RuntimeError`, 3,760 MiB | 3,154 ms, 1,200 MiB |
| 268 MB, with `maxStringLength` and `maxResultSize` raised | `RuntimeError`, 3,248 MiB | `U1001`, 1,712 MiB |

The module is 802 KiB gzipped, where it was 799.

### Audits written before, read now

The 3,944 audits of the official suite's cases at the two levels, written as JSON by 0.40.0. All
are read, 14 of which that version could not read: they nest 139 to 501 levels, past the 127 where `serde_json` stops. 3,912
are explained as it explains them once read, and 18 as they were when evaluated, which it did not: their result was `null`,
and it read them as undefined. Written again, all are what they were, but for `undefinedOperands` in 34. Read back by the
version that wrote it, an audit is the same in the cases of the suite and in 3.6 million random expressions.

## #19: the language server, and quadratic time

"Before" is `f8c17472`, the commit under the item's. On the M1 unless it says the Ryzen.

### How it is counted

A list searched for each of many items doubles its work twice where the input doubles once. `crate::counted::looked(n)`,
which is nothing outside the unit tests, counts what a search looks at: the values, the shapes or the names compared, each
once, or one for a look in a set. `twice_the_input_takes_about_twice_the_looks` loads, infers or asks each form of
`benches/growth.json` (`schemas`) at one size and at twice it, and fails past 2.25 times the looks. It is the same on every
machine, takes 3 s in four threads, and gives up at 100 million looks, as a form that grows again would take minutes. It only
sees what counts itself: `cargo xtask growth --schema <revision>` times the same forms, and its exponent, 1 for
proportional and 2 for the square, tells of the rest.

### What grew with the square

In milliseconds, by `cargo xtask growth --schema`. Those marked are products, bounded by the budget of a load or by the
names that hints compare:

| | 1,000, before | 4,000 | 16,000 | 1,000, after | 4,000 | 16,000 |
|---|---:|---:|---:|---:|---:|---:|
| Load: two enums, either | 13.6 | 123 | 1,914 | 0.19 | 0.81 | 3.38 |
| Load: two enums, both | 2.22 | 32.7 | 498 | 0.15 | 0.63 | 2.64 |
| Load: two enums of objects, both | 17.4 | 273 | 4,382 | 0.65 | 2.64 | 12.9 |
| Load: a const in each branch | 2.21 | 29.6 | 451 | 0.57 | 2.31 | 9.72 |
| Load: two lists of examples | 8.00 | 123 | 1,914 | 0.25 | 1.08 | 4.46 |
| Load: examples in each branch | 4.18 | 58.3 | 896 | 0.98 | 3.61 | 14.9 |
| Load: values of one field in each branch | 3.15 | 33.6 | 472 | 1.52 | 6.14 | 30.3 |
| Load: values of the items in each branch | 2.97 | 32.8 | 464 | 1.34 | 5.47 | 24.3 |
| Load: values of a position in each branch | 3.20 | 33.8 | 472 | 1.58 | 6.49 | 31.0 |
| Load: values of any other field in each branch | 576 | 36,772 |  | 1.19 | 4.87 | 23.1 |
| Load: values of one pattern in each branch | 576 | 36,794 |  | 1.31 | 5.34 | 24.3 |
| Load: a pattern in each branch | 37.1 | 143 | 237 | 2.10 | 9.52 | 43.8 |
| Load: fields that each branch closes to a pattern (bounded) | 40.3 | 438 | 5,952 | 20.3 | 81.5 | 145 |
| Load: a definition in each branch | 4.41 | 34.8 | 364 | 2.56 | 10.7 | 52.7 |
| Load: a definition in each schema of all | 3.35 | 22.1 | 207 | 2.43 | 10.0 | 48.9 |
| Load: a definition of many in each field (bounded) | 209 | 1,697 | 6,182 | 50.4 | 158 | 286 |
| Inference: a field in each sample | 0.60 | 13.9 | 218 | 0.19 | 0.92 | 4.49 |
| Inference: a field in each item of an array | 0.62 | 14.1 | 218 | 0.20 | 1.06 | 4.46 |
| Warnings: a comparison with each value | 2,103 | 128,625 |  | 1.07 | 4.38 | 17.4 |
| Warnings: a list of all the values | 4.46 | 65.4 | 996 | 0.36 | 1.45 | 5.90 |
| Warnings: a field of many definitions | 8.26 | 142 | 2,747 | 0.53 | 2.57 | 13.0 |
| Warnings: a field that none of many definitions has | 0.54 | 4.48 | 52.3 | 0.46 | 2.10 | 10.1 |
| Warnings: an array of each field | 6.37 | 96.1 | 1,990 | 0.85 | 3.44 | 14.8 |
| Warnings: variables bound and read | 1.80 | 16.5 | 192 | 1.17 | 4.76 | 19.8 |
| Warnings: declared variables | 2.18 | 27.0 | 357 | 0.41 | 1.76 | 7.30 |
| Warnings: declared functions | 4.13 | 44.3 | 558 | 1.54 | 6.15 | 25.7 |
| Warnings: functions defined and called | 14.0 | 204 | 3,149 | 2.69 | 11.0 | 45.6 |
| Warnings: unknown fields among as many (bounded) | 47.4 | 837 | 14,784 | 31.6 | 68.8 | 63.4 |
| Completion: the values left of a list | 10.4 | 156 | 2,413 | 0.63 | 2.60 | 10.7 |
| Completion: the fields of many definitions | 0.44 | 4.00 | 50.4 | 0.33 | 1.55 | 7.78 |
| Completion: the values of a field of many definitions | 15.6 | 253 | 3,805 | 0.89 | 3.99 | 21.5 |
| Completion: variables bound | 1.88 | 15.6 | 171 | 1.21 | 4.87 | 20.2 |
| Hover: a field of many definitions | 6.91 | 130 | 2,363 | 0.55 | 2.48 | 13.2 |
| `uses`: a field of many definitions | 2.71 | 39.8 | 614 | 0.35 | 1.68 | 9.31 |
| The list of fields: those of many definitions | 3.79 | 48.4 | 720 | 1.03 | 4.89 | 28.8 |
| `changes`: the values of a field | 0.52 | 2.28 | 9.21 | 0.37 | 1.59 | 6.53 |

Ten other forms were in proportion already, or bounded, and take from 3% less to 2% more. One takes longer: a variable
bound again and again, 0.66 ms for 1,000 times where it took 0.56, and 11.3 for 16,000 where it took 8.98, as each
binding is now in a map of its name.

### Definitions that may each be any of the others

A syntax tree, or FHIR's resources: `any` is an `anyOf` of references to all the definitions, whose fields are of `any` in
turn. Each place asked for what all of them say, for each of them. In milliseconds:

| | 250, before | 500 | 1,000 | 2,000 | 250, after | 500 | 1,000 | 2,000 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Warnings about a field, `x.next.kind` | 16.0 | 88.5 | 511 | 3,307 | 0.37 | 0.75 | 1.54 | 3.18 |
| About one of arrays | 15.1 | 83.3 | 490 | 3,228 | 0.33 | 0.69 | 1.46 | 3.07 |
| Completion of the fields | 16.0 | 86.5 | 502 | 3,269 | 0.34 | 0.69 | 1.42 | 2.96 |
| Of the values | 8.6 | 45.7 | 266 | 1,703 | 0.32 | 0.63 | 1.27 | 2.65 |
| Of twenty fields | 22.8 | 122 | 722 | 4,780 | 0.12 | 0.21 | 0.42 | 0.88 |
| A hover | 44.4 | 241 | 1,438 | 9,513 | 0.36 | 0.71 | 1.48 | 3.07 |
| `uses` | 25.3 | 144 | 894 | 6,095 | 0.21 | 0.43 | 0.87 | 1.87 |
| `uses`, of a value read whole | 31.7 | 181 | 1,118 | 7,622 | 0.33 | 0.68 | 1.37 | 2.97 |
| The load | 1.24 | 2.73 | 6.53 | 14.3 | 1.14 | 2.28 | 4.55 | 9.26 |

A definition is read once for an answer now, however many places refer to it. A probe asked the same of thirteen kinds of
such schemas (arrays, tuples, `nullable`, other fields, patterns, conditions) with 110 expressions, which found three more
places where each was read again: tuples told in words, and `*` and `**` over what only some of the values are.

### Arrays of one another

Told in words, the type of an array has that of its items, eight levels deep, and each level told all the definitions again.
A few definitions, each an array of any of them:

| | The list of fields, before | The types in it | After | |
|---|---:|---:|---:|---:|
| Two definitions, 310 bytes | 0.63 ms | 26 KB | 0.012 ms | 2.2 KB |
| Three, 509 bytes | 20.7 ms | 559 KB | 0.021 ms | 2.5 KB |
| Four, 747 bytes | 254 ms | 4,817 KB | 0.034 ms | 2.1 KB |

A hover over one took 0.26, 1.7 and 12.6 ms, of 5, 80 and 535 KB, and takes 0.010 to 0.026 for 0.7 KB; over one of forty
definitions, 1.65 ms. An array is told once at each level, and as `array` alone past 120 characters for each level around it.

Each name that an expression reads of a recursive schema whose values may be arrays of one another doubles the paths of its
`uses`: `a.b` may be `a[].b`, `[].a.b` or `[].a[].b`. With `a.a.a…`:

| Names | Before | Paths | After | Paths |
|---:|---:|---:|---:|---:|
| 8 | 0.67 ms | 1,278 | 0.59 ms | 1,278 |
| 12 | 11.9 ms | 20,478 | 10.7 ms | 20,478 |
| 16 | 239 ms | 327,678 | 52.8 ms | 61,689 |
| 100 | | | 62.6 ms | 61,856 |

Past a weight, the paths are listed again from the start by the nearest first, and what is under a definition once. The first
version changed the order as it passed the weight, and lost the plain path, `a.a.a`, whose definition it had listed under an
array; a unit test has it.

### The server, and `check`

| | Before | After |
|---|---:|---:|
| `check --schema` of ten comparisons with an `enum` of 20,000 values | 7,380 ms | 6.9 ms |
| `check --json` of a file with 2,500 errors | 20.7 ms | 15.1 ms |
| With 10,000 | 169 ms | 22.4 ms |
| With 40,000, 160 KB | 2,477 ms | 82.7 ms |
| An edit at 1,000 places at once, through the server | 10.5 ms | 3.6 ms |
| At 4,000 | 126 ms | 14.1 ms |
| At 16,000 | 1,903 ms | 60.1 ms |
| 1,000 warnings in one line, through the server | 11.8 ms | 4.2 ms |
| 4,000 | 139 ms | 16.1 ms |
| 16,000 | 2,091 ms | 63.8 ms |
| `check -f` of a file whose folder is tested against a pattern of six `*a` | 150 ms | 5.9 ms |
| Of eight | 2,250 ms | 5.9 ms |
| Of nine | 7,591 ms | 6.3 ms |

On the Ryzen, `check -f` of 40,000 warnings in as many lines takes 309 ms, where it took 5,078: the line and the column of
each were counted from the start of the file, by the engine and again by the command.

The audit of an expression in Python, by the wheel of each, of conditions with a text of one letter:

| Conditions | `e`, before | After | `é`, before | After |
|---:|---:|---:|---:|---:|
| 1,000 | 4.7 ms | 4.6 ms | 10.9 ms | 3.1 ms |
| 2,000 | 5.5 ms | 5.5 ms | 39.6 ms | 5.7 ms |
| 4,000 | 11.3 ms | 11.4 ms | 149 ms | 11.8 ms |
| 8,000 | 23.3 ms | 23.5 ms | 579 ms | 24.4 ms |

### Where there are few

Most schemas list a few values, and most values have one shape. A set costs more there than it saves, so each is made past
a number of them (16 to 128) and boxed. Both versions in one program, medians of fifteen rounds, 99 answers over the store's
order and eight real schemas: 3.0% less time in the geometric mean. By what is asked: completions −6.1%, lists of fields
−13.3%, warnings −1.3%, loads −1.2%, schemas written 0.0%, and `uses` +10.9%, 1 to 8% where it lists hundreds of paths. Where
it lists a few it takes 0.1 to 0.6 µs more, whatever they are.

| | Before | After | |
|---|---:|---:|---:|
| Warnings about `$count(items) > 2` | 2.51 µs | 2.58 µs | +2.9% |
| About the shipping rule | 38.0 µs | 40.1 µs | +5.5% |
| About a rule with three wrong names | 18.7 µs | 11.6 µs | −38.3% |
| A completion after `env.*.`, of tox | 119 µs | 73.0 µs | −38.4% |
| After `compilerOptions.`, of a `tsconfig.json` | 56.8 µs | 52.6 µs | −7.5% |
| A hover over `items.unitPrice` | 2.32 µs | 1.81 µs | −21.9% |
| The list of the fields of a GitHub workflow | 134 µs | 116 µs | −13.0% |
| Of tox | 4,501 µs | 3,525 µs | −21.7% |
| `uses` of `customer.name` | 0.68 µs | 0.80 µs | +17.6% |
| `uses` of `$`, of a GitHub workflow | 224 µs | 232 µs | +3.5% |
| Of `$`, of `cargo-make`'s | 204 µs | 219 µs | +7.4% |
| `parse_recover` of an expression with 60 errors | 6.10 µs | 3.77 µs | −38.2% |

The load, by `cargo xtask ab f8c17472 . --mode schema`: 2,000 definitions 24.1 and 24.3 ms (+0.6%), 300 branches 25.8 and
25.9 (+0.4%), 100 documents 9.73 and 9.70 (−0.3%). An evaluation, by `cargo xtask ab f8c17472 .`: 25 cases from 2.2% less to
1.1% more, their noise, as its path did not change.

The module is 820 KiB gzipped, where it was 802. Compared function by function, by the names that `cargo rustc` leaves in it, it
has 53 KB more of code: 33 in `jlens-schema` itself, and 14 in hash tables, which are generated for each type of key and value.
It had come to 825: a sort of the shapes of the branches, which came in order already, was 3.5 KB of code, and the lexer's scan,
generated for each function that called it with empty closures, 2.

### How the two versions were compared

- Random schemas and expressions, both versions in one program, every answer: some 15,000 a minute in one process, and two
  million while the item was made. The same with every bound of "a few" at 1 (`FEW`, `FEW_LISTED`), so that small schemas take
  the paths of long lists. What differs is explained: what branches say of a pattern or of any other field, read as what they
  say of a listed one; a value that an `enum` itself has twice; examples there twice; and types cut.
- The 1,084 schemas of SchemaStore at `abb9eed8`: reports, the schemas as they are read and written, 1.27 million fields,
  and the services at 6,700 places, with eight expressions at each. Seven completions after `**.` offer more, or in another
  order, as meant.
- That second comparison found what the first had not: in `buf`'s schema, whose rule lists 73 examples, a `then` and an
  `else` that both refer to it gave each example twice. A long list lost what it had twice before what the conditions say
  was joined to it, and not after. The random schemas list a handful of values: **real ones have the lengths that a
  generator does not.**
- An answer may grow by its length, as the types of arrays in words and the paths of `uses` did. A count of looks says
  nothing of that, and the time does.

## #20: the command, its files and `jlens.json`

The release builds of `cca0591e` and of this item on the M1, each case in turn, the best of 3 to 60 runs, the output to
`/dev/null`:

| | Before | After |
|---|---:|---:|
| `eval --ndjson`, 400,000 lines of 62 bytes | 128 ms | 126 ms |
| The same with `--filter` | 118 ms | 116 ms |
| `eval --ndjson`, 60,000 orders of 371 bytes | 89.5 ms | 88.2 ms |
| `eval`, one document of 34 MB | 70.7 ms | 71.0 ms |
| `eval`, a document of 8 bytes | 3.0 ms | 3.0 ms |
| `check` of one rule | 3.1 ms | 3.1 ms |
| `check` of 2,000 lines with a warning each | 13.9 ms | 15.1 ms |
| `check` of 2,000 errors in one line | 8.4 ms | 10.7 ms |
| `check` of 2,000 files, one pattern for all | 37.2 ms | 37.1 ms |
| 1,000 files, an entry with the path of each | 210 ms | 22.0 ms |
| 2,000 files | 803 ms | 41.8 ms |
| 1,000 files, an entry with a `*` for each | 411 ms | 42.8 ms |
| 2,000 files | 1,630 ms | 130 ms |
| 500 files whose entries name one schema of 107 KB | 1,100 ms, 855 MB | 18.8 ms, 10 MB |
| 1,000 files | 2,307 ms, 1,701 MB | 32.5 ms, 12 MB |

- **The lines of `--ndjson`** are read as bytes into one buffer, and looked at as text once, where each was a `String` of its
  own.
- **The report** takes some 0.6 µs more for each problem, and 1.2 in a long line, to tell how many columns the characters
  take. What it writes no longer grows with the lines: 10,000 errors in a line of 40 KB are 3.3 MB, where they were 601.
- **The entries whose pattern is a path** are looked up by it. Those with a wildcard are asked in turn, 45 ns each, so
  2,000 files with one each still take time in proportion to the square: no configuration seen has more than a few.
- **What an evaluation and a load take** is the same: `cargo xtask ab cca0591e .` gives from 1.4% less to 1.7% more over its 25
  cases, their noise, and `--mode schema` 1.6% less to 0.2% less. Reading a text asks once whether it starts with a mark,
  and a service holds its schema behind an `Arc`.

## #21: what `Debug` shows, and the stack it takes

"Before" is `839fe2a5`, the commit under the item's.

### Deep values shown

On the Ryzen, release, one value for each kind that nests: an expression of 990 calls or operators, or of 450 filters, a
document, an error and bindings that hold 990 levels, an audit of 1,000 nodes, or of values of 980 levels.

| | Before | After |
|---|---:|---:|
| `{:?}` on a thread of 128 KiB | each of the 15 overflows it | 0.01 to 2.9 ms |
| `{:?}` on one of 1 MiB | the two of 450 filters overflow it, 0.2 to 4.3 ms for the others | 0.01 to 2.7 ms |
| `{:#?}` on one of 1 MiB | 3.3 to 3.6 s for the values; over 10 s for the expressions | 0.02 to 94 ms |

- **What took seconds** is how the standard library indents: `{:#?}` passes each text through a writer of its own for each
  level above it. The JSON is indented by its writer, which knows the level.
- **A `serde_json::Value`** that an application shows by itself still overflows 128 KiB: its `Debug` is `serde_json`'s.
- **`Read`** keeps its derived `Debug`: 100 levels, the most it has, take 96 KiB of stack, and `{:#?}` 25 ms.

### `Read` on a small stack

The least stack on which each operation on 100 nested fields runs, on the Ryzen in release, of the sizes 16, 24, 32, 48, 64,
96 and 128 KiB: `serde_json::to_value`, `from_str` and `Deserialize` from a `Value` took 96 KiB, and take 16. The others
took 16 already.

### An audit written on a small stack

6,255 nodes on a thread of 128 KiB: 156 ms before, 2.25 after. Each node asked `grow` for room and got a piece of stack of
its own, as less than what `grow` keeps was left of the thread's: the tree is written on one piece now, taken at its root.

### JSON text in JavaScript

The guide said that `evaluateJson` is the faster way for a document at hand as text. In Node.js 24 on the M1, the median of
the runs of 1.5 s, in milliseconds:

| | `JSON.parse`, `evaluate` | `evaluateJson` |
|---|---:|---:|
| `$sum(rows.price)` over 100,000 items, 6.6 MB of text | 34.1 | 37.2 |
| `rows[5].name` over the same | 19.2 | 36.4 |
| `rows[qty = 3]` over 50,000 | 48.4 | 33.7 |

In Python the first takes 69.9 ms with `json.loads` and `evaluate`, and 16.0 with `evaluate_json`.

### What an evaluation and a load take

The same. `cargo xtask ab 839fe2a5 .` on the M1 gives from 1.5% less to 0.9% more over its 25 cases, by the fastest rounds,
0.2% less in the mean, and `--mode schema` within 0.1%. The medians of the rounds said 1% more in 23 of the 25: with the sides
swapped they said so of the commit before, so it is the order of the rounds, which the fastest ones do not show.

### The WebAssembly package

839,967 bytes gzipped, where it was 839,519: 821 KiB of the 840.

## #3: what an expression reads

"Before" is `83df408f`, the commit under the item's. On the M1 unless it says the Ryzen.

### An input cut by what is read

A text of 1,000 records of 40 fields, 1.42 MB, parsed by what the expression reads of it and evaluated, in microseconds, the
shortest of 60. WebAssembly and Python cut by `reads()` before, and Java by `reads(bindings)` where one was a function:

| | Before, by `reads()` | Before, by `reads(bindings)` | After |
|---|---:|---:|---:|
| `$sum(records[status = 'open'].amount)` | 1,264 | 1,288 | 1,287 |
| The same with a function of the expression's, `× $rate` | 3,259 | 3,237 | 1,289 |
| The function called in a `$map`, `× $rate` | 3,373 | 3,364 | 1,355 |
| `$round(?, 2)` in a variable, called for each | 3,309 | 3,304 | 1,349 |
| `+ $tax(100)`, a host function | 3,225 | 1,266 | 1,265 |
| A function in an object beside `$rate`, called from it | 3,277 | 3,278 | 1,273 |

Java maps, 1,000 of 40 fields, with a host function in the bindings, the shortest of 6 s of evaluations in one JVM:

| | Before | After |
|---|---:|---:|
| `$sum(items[status = 'open'].(price * quantity))` | 228.9 µs | 229.7 |
| The same, `* $rate(country)` | 359.1 | 230.2 |
| `($net := function($p) { $p * (1 - $discount) }; $sum(items.$net(price)) * $rate(country))` | 305.5 | 189.3 |

A map of more than 16 fields that the expression reads whole is asked for each field that the evaluation reaches, by a call
back of its own; the fields that it reads are written with the list otherwise.

### The analysis

In microseconds, the shortest. `sites` is what `rename` asks, which also keeps where each field is read:

| | `reads`, before | after | `sites`, before | after |
|---|---:|---:|---:|---:|
| The suite's 1,978 expressions | 1,688 | 1,319 | 2,352 | 1,657 |
| `a.b.c > 1` | 0.88 | 0.50 | 1.46 | 0.88 |
| A rule of five fields | 2.42 | 1.75 | 4.12 | 2.67 |
| A rule with a function | 2.50 | 1.83 | 3.62 | 2.12 |
| A group-by, `orders{…}` | 4.96 | 2.42 | 8.54 | 4.17 |
| 20,000 different fields | 19,410 | 4,741 | 26,815 | 7,899 |
| Groups 80 deep, each label read inside | 1,177 | 128 | 1,614 | 447 |

- **Compiling** takes the same, 2.67 µs for the rule with a function. The Java package ran the analysis with it, for `reads()`
  to answer at once, and no longer does.
- **`input_read`**, which `evaluateJson` asks at each evaluation, takes 7 ns once the expression has its answer, and 9 to 17
  with host functions, however many, where the application keeps its bindings. Where it makes them for each evaluation, 23 ns
  for one function and 70 for five, beside the 190 and 540 that making them takes: their names and signatures are compared
  with those of the first sets.
- **What it answers** of the suite's expressions: 92 read the input whole before, of the 1,864 that compile apart from their
  bindings, and 87 do now. Those five apply a built-in in part, as `$substring(?, 0, 5)`.

### That it grows with the expression

In milliseconds; nothing where half the size took over 0.5 s:

| `reads` of | 250, before | 1,000 | 4,000 | 250, after | 1,000 | 4,000 |
|---|---:|---:|---:|---:|---:|---:|
| Values that `$map` makes of one another | 267 | | | 0.60 | 2.46 | 10.0 |
| Arrays of the variable before and of a field of it | 148 | 745 | | 0.42 | 1.71 | 6.95 |
| One variable that each statement adds a field to | 29.8 | 216 | 978 | 0.34 | 1.15 | 4.44 |
| Reads of a variable of 200 fields | 54.2 | 216 | 864 | 0.57 | 2.14 | 7.90 |
| The same, each in an array | 36.8 | 147 | 586 | 0.10 | 0.26 | 0.90 |
| Its order by a field, again and again | 65.9 | 263 | | 0.66 | 2.45 | 9.73 |
| Variables passed on for each item | 49.9 | 220 | 969 | 0.63 | 2.48 | 10.0 |
| Calls with a context of 128 places | 76.9 | 305 | | 0.25 | 0.88 | 3.43 |
| Fields under a value of 128 places, 90 steps deep | 853 | | | 1.79 | 3.89 | 12.6 |
| Fields of a value of 128 places, each another | 160 | 676 | | 6.24 | 7.49 | 11.8 |
| Calls of one function | 0.36 | 1.52 | 6.08 | 0.16 | 0.64 | 2.58 |

| `reads` of what nests | 60, before | 240 | 900 | 60, after | 240 | 900 |
|---|---:|---:|---:|---:|---:|---:|
| Steps `[$, a]` | 5.84 | 133 | 639 | 0.05 | 0.29 | 1.23 |
| Arrays of choices, one in another (30, 120, 240) | 0.09 | 1.82 | 8.40 | 0.02 | 0.09 | 0.17 |
| Tuples that leave blocks, one in another (30, 120, 240) | 0.80 | 37.9 | 121 | 0.04 | 0.22 | 0.49 |

- **`sites`** of the same forms took up to 2.4 s, and takes up to 63 ms, where it stops at a million names in the paths that it
  tells. Over the text of 4.3 KB that reads fields under a value of 128 places 500 times it took 1.57 s and 1.2 GB, and
  takes 40 ms and 76 MB.
- **Two forms are products** and stay, each with its limit: reads in blocks one in another, each of which looks for its
  variable in all of them (2.9 ms for 240 blocks and 1,920 reads, where it took 5.5), and values to which each block adds
  places, up to 256.

`rename` in milliseconds, on the Ryzen, by `cargo xtask growth --schema`:

| | 1,000, before | 4,000 | 16,000 | 64,000 | 1,000, after | 4,000 | 16,000 | 64,000 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Of each field | 7.2 | 58.5 | 866 | 14,953 | 3.7 | 15.6 | 78 | 421 |
| Of a field of each value used whole | 9.5 | 108 | 1,810 | 72,807 | 4.5 | 20 | 103 | 483 |
| Of one value used again and again | 2.3 | 18.5 | 129 | 1,598 | 1.5 | 6.5 | 30 | 162 |

### How the two versions were compared

Each expression of four generators, and of the suite, is analysed by both versions, and evaluated on its whole input and on
what each says that it reads: 1.66 million expressions in four minutes. No result of the new version differs. Five expressions
read more than before. In four the older version left out what the evaluation reads: `reads` in 0.40.0 is wrong
there, as the changelog tells. The fifth puts a value in itself, `{"k": [$j.t, $j][$exists($j := s)]}`, and the analysis gives
up at its eighth round, as the older one does over simpler ones.

An input cut by the reads has nothing where they do not look, and a field left out by mistake may give the same there. So 1.4
million expressions more were evaluated with other values in all that the new version leaves out, and new fields: none gives
another result. The repository's properties do so too since.

Of 23 defects put in the analysis one at a time, the unit tests find all, and so does the property, with as many cases as CI
runs. It found 20 or 21 before its generator had a form for each of the other three.
The 16 properties of `reads` pass a million cases each.

### What an evaluation takes

The same. `cargo xtask ab 83df408f .` gives from 2.0% less to 1.4% more over its 25 cases, and 2.6% less to 2.6% more over a
document, by the fastest rounds. In Java, the smallest evaluations of all take 0.35 µs over a map and 0.42 over a text, as
before, and with a host function 0.69 over a map, where they took 0.75 to 0.77. In Node.js, which makes the bindings for each
evaluation, `customer.name` takes 2.0 µs and `total * $rate(1)` 4.0: from the same to 4% more than before in one build of the
package, and to 2% in another, whose code differs by the few instructions of one comparison.

### The WebAssembly package

841,350 bytes gzipped, where it was 839,967: 822 KiB of the 840.

## #29: how large the answers of `uses` and of the list of fields may be

"Before" is `aaabf2da`, the commit under the item's. On the M1 unless it says the Ryzen.

### What is a product

A schema says once, in a definition, what each place that refers to it has. An answer has an entry for each place, so it is as
long as the places times what the definition says. #19 made each place cost what it lists; what it lists was still a product.
Three things now keep it from being one:

- **What many places read is read once.** A definition that stands for more than 16 shapes, and refers to others, is gathered
  once for the answer, with what is asked of it: which of its shapes have a name, an item or a type, and what they say.
- **What is said again has a limit**, 8 MiB for each value read. It is known by where it is in memory: what a load copied is
  told at the place of each copy, and is as long as the schema. Past the limit, an entry has a digest of it.
- **What is held has a limit**, 256 MiB for each value read, or 16 times the bytes of the schema: past it the nearest paths are
  listed, by the same second pass that #17 and #19 take where a schema leads back to itself.

Milliseconds, megabytes held at the peak, and megabytes of JSON, of a schema with as many fields, definitions, values or
patterns as the column says. `**` is the `uses` of all:

| | 1,000, before | 1,000, after | 2,000 | 8,000 |
|---|---:|---:|---:|---:|
| Fields of one list of values, the list of fields | 19.6, 80, 11.0 | 7.4, 29, 4.0 | 6.9, 29, 4.2 | 13.2, 35, 5.1 |
| `**` | 19.4, 80, 11.0 | 6.1, 29, 3.9 | 6.9, 29, 4.1 | 13.4, 35, 4.9 |
| Completion | 94.8, 14, 16.0 | 2.5, 1, 1.1 | 4.0, 2, 1.5 | 12.1, 6, 4.1 |
| Of two lists, the list of fields | 156, 152, 14.9 | 32.0, 33, 3.3 | 35.1, 34, 3.6 | 45.8, 39, 4.6 |
| Of one with 1,000 keywords, the list of fields | 53.9, 210, 11.9 | 22.5, 86, 4.9 | 23.2, 87, 5.5 | 38.6, 101, 7.2 |
| Fields of each of many definitions, any of them, the list | 312, 36, 0.1 | 1.6, 1, 0.1 | 5.2, 2, 0.2 | 27.4, 8, 0.7 |
| The same, one of them or an array of them | 752, 71, 0.2 | 3.5, 2, 0.2 | 7.1, 4, 0.3 | 32.3, 12, 1.1 |
| Any of them beside another, the list | 1,262, 125, 7.4 | 848, 90, 3.4 | 1,755, 159, 0.9 | 1,884, 198, 0.04 |
| `**` | 902, 124, 7.2 | 661, 89, 3.2 | 1,134, 159, 0.8 | 1,253, 198, 0.02 |
| Definitions each any of the next or its own, the list | 296, 38, 0.2 | 137, 13, 0.2 | 842, 91, 0.4 | 1,878, 144, 0.05 |
| Completion | 14,424, 0.3, 0.1 | 211, 1, 0.1 | 869, 1, 0.2 | 14,363, 5, 0.6 |
| Names against patterns, the list | 1,016, 1, 0.1 | 23.4, 1, 0.1 | 90.7, 2, 0.2 | 201, 12, 0.02 |
| Patterns beside each field, the list | 2,028, 2, 0.2 | 47.7, 3, 0.2 | 194, 10, 0.3 | 234, 36, 0.6 |
| `**` | 2,904, 439, 54.0 | 561, 288, 27.4 | 552, 292, 28.0 | 578, 316, 28.0 |
| The positions of a tuple beside arrays, `**` | 797, 244, 0.1 | 570, 173, 0.1 | 654, 175, 0.05 | 685, 192, 0.02 |
| Objects open to any name, any of them, the list | 174, 52, 0.1 | 172, 52, 0.1 | 518, 112, 0.1 | 603, 127, 0.02 |
| A long name over many, `**` | 8.6, 8, 4.0 | 8.4, 5, 4.0 | 33.9, 17, 16.1 | 622, 261, 256 |

The last lines are products still, and end at the limit on what is held: a union beside another has shapes of its own at each
place, a pattern and a position have a path of their own, and each path has the names on its way. There the answer lists fewer
paths as the schema grows, the nearest, in 0.2 to 1.9 s. Over 64,000 of each, by `cargo xtask growth --schema .`, they take from
0.03 to 4.5 s, and the exponent of no other form passes 1.31.

Completion has the first two of the three, with 1 MiB for what the documentation of one list says again, as a list is asked for
at each key. It has no limit on the shapes read: over the last form that it has in the table, and over a union beside another,
it takes the square of the definitions, 0.9 s for 2,000 of them, where 1,000 took 14 s.

### Against real schemas

The 1,084 schemas of SchemaStore, each read whole, in the list of fields too: the one that says the most again says 1.93 MB,
counted by what is said and not by its place, and the one that holds the most holds 104 MB, some 200,000 paths. The limits are
four and two and a half times those. All give the answers that they gave.

### How it is counted

`twice_the_input_takes_about_twice_the_looks` counts the bytes of the answer too, with the looks, and fails where twice the
input gives an answer more than 2.25 times as long. A count of looks says nothing of an answer that grows by what each entry
says, as #19 noted of the types of arrays. 21 forms more are in `benches/growth.json`, six of them the products above.

### Everyday answers

Both versions in one program, medians of 21 rounds, 99 answers over the store's order and eight real schemas: 1.4% more time in
the geometric mean. By what is asked: `uses` +7.0%, completions +1.5%, lists of fields +1.3%, loads +0.4%, warnings −0.1%, hovers
−0.4%.

| | Before | After | |
|---|---:|---:|---:|
| `uses` of `customer.name` | 0.79 µs | 0.90 µs | +13.9% |
| Of the guide's shipping rule | 3.27 µs | 3.66 µs | +11.9% |
| Of `$`, of a GitHub workflow | 230 µs | 242 µs | +4.9% |
| Of `$`, of tox | 4,045 µs | 4,141 µs | +2.4% |
| The list of the fields of a GitHub workflow | 117 µs | 123 µs | +5.2% |
| Of tox | 3,517 µs | 3,447 µs | −2.0% |
| A completion after `on.push.`, of a GitHub workflow | 4.87 µs | 5.33 µs | +9.4% |
| After `items.`, of the store's order | 4.88 µs | 4.38 µs | −10.2% |

The load, by `cargo xtask ab aaabf2da . --mode schema`: 2,000 definitions 24.1 and 24.3 ms (+0.5%), 300 branches 26.0 and 25.6
(−1.5%), 100 documents 9.63 and 9.67 (+0.4%).

### Against 0.40.0, item by item

Each item compared itself with the one before it, so what they add up to was in no measure. The same program with 0.40.0 on one
side, and on the other each commit that changed what a schema answers: medians of 15 rounds, over the 78 of the 99 answers that
are as long in all of them. Another run of the last column differs from it by up to 3.5 points.

| | Answers | #16 | #17 | #28 | #18 | #19 | #3 | #29 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Warnings | 21 | 0.0% | +3.0% | +12.7% | +12.5% | +10.8% | +10.4% | +12.0% |
| Completions | 25 | −0.1% | +0.1% | +6.9% | +5.0% | −0.8% | −0.5% | +0.6% |
| Hovers | 3 | −0.5% | +2.2% | +7.0% | +7.3% | +1.3% | −1.4% | 0.0% |
| `uses` | 5 | +0.3% | −0.1% | +2.8% | +0.3% | +15.2% | +16.3% | +36.7% |
| Lists of fields | 3 | +0.8% | +1.0% | +9.8% | +6.5% | −5.0% | −4.9% | −3.9% |
| Loads | 9 | −19.5% | −19.9% | −17.3% | −17.9% | −18.1% | −18.6% | −18.4% |
| Compiling | 4 | +0.6% | −0.3% | +0.5% | −0.6% | −10.5% | −11.3% | −10.0% |
| An inference from 50 samples | 1 | +9.2% | +11.3% | +7.5% | +8.5% | +8.6% | +7.9% | +8.5% |
| All, with the schemas written back | 78 | −4.9% | −4.1% | +4.3% | +3.2% | +0.6% | +0.4% | +2.5% |

In time these are small: `uses` takes 0.1 to 1.5 µs more a call, over five answers of a few paths, and the warnings of a rule
with twenty variables 89 µs, where they took 80. #22 measures them again, and decides whether any is worth looking for.

### The WebAssembly package

852,280 bytes gzipped, where it was 841,350: 832 KiB of the 840. It had come to 864,913, over the budget, and the names that
`cargo rustc` leaves in the module told where. Of the 53 KB more of code, 27 were generic code made again for new types:

- **A map for each kind of what is kept**, seven of them, 0.8 KB each and more: one table by address (`ByAddress`) has most of
  them, over the `HashMap<usize, usize>` that the module had already.
- **`BTreeMap::append`**, 3 KB, for some paths that a loop inserts.
- **A `BTreeSet` of names**, 5 KB with the sort that `collect` takes, for a list of two or three.
- **Chains of iterators**, each with its type: the four ways to go through a union have one now, as each keeps its shapes in a
  list, not their positions.
- **A record made empty and then set field by field**, which drops what each field had: it is made at once.

9.7 KiB of the 23 went by the first three, with loops in `Room`, and 2.8 by the others. What is left of generic code is the
`BTreeMap<String, String>` of `omitted`, 4 KB, which is what the API should have.

### How the two versions were compared

- Random schemas and expressions, both versions in one program, every answer: 29,295 rounds, one in four of them with unions of
  many definitions beside others, `null`, arrays and conditions, and 28,145 more with every bound of "a few" at its lowest, so
  that small schemas take the paths of large ones. No answer differs.
- The 1,084 schemas of SchemaStore at `abb9eed8`, by both programs: 1,265,416 fields, 61,700 answers of `uses` and 100,616 of
  each question of an editor. None differs.
- What an answer leaves out is compared with the whole answer, over random limits, by a property: each entry that a limited
  answer has says what the whole one says, or that it leaves it out, with the digest of that. It found that of the positions of
  a tuple that read alike a limited answer may list another than the whole one, as the nearest is another, which stays.
- 38 rules broken one at a time, each found by a test of the crate. Four were by none at first, one of them older than this item:
  that what is under a definition is listed once where very many of its values are read whole.
- **A bound at 1 may measure something else.** With `FEW_LISTED` at 1, each list of a load counts more of its budget, and small
  schemas end it: the two versions then differ in what they copied. That bound is left as it is in the comparison.

## #24: where an error is

Before is `ba439868`, the commit under the item's. On the M1, `cargo xtask ab` of 10 rounds, with six cases more than
`benches/cases.json` has.

### Three forms of the same change

| Case | Before | The place in an array, `binary` with its errors in line | Errors out of line | The id of the `~>` alone |
|---|---:|---:|---:|---:|
| `recursion` | 226 µs | +1.9% | −0.4% | +0.5% |
| `max and min` | 18.3 µs | +1.6% | +1.6% | +1.5% |
| `filter + aggregate` | 24.9 µs | +1.3% | +1.5% | +0.9% |
| `distinct items` | 49.9 µs | +1.2% | +0.2% | +2.1% |
| `($f := $trim ~> $uppercase; 1)` | 488 ns | | +17.7% | +0.8% |
| `($f := $trim ~> $uppercase; $f(' a '))` | 871 ns | | +9.2% | −2.4% |
| `items.$f(color)`, `$f` a composition | 73.7 µs | | +0.9% | +0.2% |
| `items.(color ~> $uppercase)` | 31.7 µs | | +0.8% | +0.1% |
| `items.(color & code)` | 30.0 µs | | +0.2% | +0.3% |
| `items[color = code]` | 21.6 µs | | +1.1% | +1.0% |

- **The errors of an operator are placed out of line.** `&` and `=` place theirs in three places more, each a copy of the
  closure in `Evaluator::binary`: `recursion`, which passes there most, took 1.9% more, and takes what it did.
- **A composition keeps the number of its `~>`**, by which an error finds the node and the names in the tree. An array of the
  position and the two names was five values and two texts to allocate for each composition made: 85 ns.
- **The rest is the program's layout.** The 25 cases of the workload go from −1.8 to +2.1%, with a mean of 0.0%. As `max and
  min` was 1.5% slower in each of the three builds, instructions and cycles were counted, in programs that evaluate a fixed number of times:

| An evaluation of | Instructions before | After | Cycles before | After |
|---|---:|---:|---:|---:|
| `$max(items.unitPrice) - $min(items.unitPrice)` | 174,264 | 174,431 | 30,124 | 30,178 |
| `filter + aggregate` | 443,346 | 443,513 | 81,750 | 81,321 |
| `$distinct(items.color)` | 234,544 | 234,871 | 42,008 | 42,224 |
| `recursion` | 3,824,198 | 3,826,261 | 741,617 | 737,386 |
| `($f := $trim ~> $uppercase; 1)` | 8,127 | 8,170 | 1,644 | 1,653 |

### The text of `evaluateJson`

`format_json_within` counts the text as it writes it, and measures a string that may pass the limit before it writes it. In
Node.js on the M1, both packages in one process, medians of 54 rounds, twice:

| Result | Before | After | |
|---|---:|---:|---:|
| A name of an order | 72.0 µs | 72.0 µs | 0.0% |
| The order whole, 200 items | 366 µs | 359 µs | −1.9% |
| 10,000 items | 6,914 µs | 6,785 µs | −2.0% |
| 2,000 texts with escapes | 668 µs | 670 µs | +0.2% |
| 5,000 numbers | 282 µs | 280 µs | −0.9% |

The module takes 835 KiB gzipped of its 840, 3 more: the text written with a limit is code of its own.

### The differential

20,000 cases take 17 s on the Ryzen, the whole command, where they took 45: jlens evaluates them in up to four threads, and jsonata-js in as many
processes. Its runner was compared with the one before it over the same 20,000 cases: the same outcomes. 420,000 cases of four
seeds agree on what their errors tell. The runner had worker threads at first. Two traps of theirs:

- V8 gives a thread that has no memory left 16 MB more to end in, and one that asks for more at once ends the whole program: a
  run of 200,000 cases ended so, in one of the thirty that loop without end in jsonata-js.
- What fails in the thread was a case that hangs, an error of the runner too: with a change that jsonata-js does not have,
  every case hung, none differed, and the command passed. An error of the runner now fails it.

## #27: the packages' code laid out for the processor

A Ryzen keeps the instructions that it decoded in a cache of 64 sets of 8 lines, by bits 6 to 11 of their address (Zen 2). How
much of an evaluation comes from it follows from where the linker put each function, which any change of the source
moves. The plan asked how far builds spread by that alone, as they come and aligned.

### Builds that differ in addresses alone

A change of the source moves the code and changes it too, so the builds are one compile of each library, linked again. The last
`rustc` of a package leaves an object with all of its Rust code, the standard library's included (fat LTO, one codegen unit):
`-C save-temps` keeps it, `--print link-args` tells how it is linked, and linking it again gives the same file, byte by byte. Two
ways of moving its functions:

- **An order drawn by chance**: lld's `--shuffle-sections`, an order file on macOS, the object's sections written in another
  order on Windows. Each took some 2% more than the compiler's own order, whichever the alignment: `rustc` leaves a function near
  those that call it, and chance does not. It measures what no release meets.
- **The compiler's order, with one function in sixteen followed by 16 to 496 bytes that nothing runs**, as when the code of some
  grows (the size of their sections in the object; on macOS one in sixteen moved by an order file). The builds below are these.

### Telling builds 0.3% apart

Two runs of one build differed by 3 to 5%, in the cycles of the whole process too. What it took:

- The processor's counters read in the process, around 1.5 ms of evaluations of a case: the thread's cycles in user mode, and the
  operations that came from the cache (event `0x02aa`) and that were decoded (`0x01aa`). On Windows and on the M1, the time.
- The cases in turn, 10 to 12 times over, and the least that each took: what else runs on the machine adds to a slice, and never
  takes from it. A run repeats within 0.3 to 0.5%, on a machine in use.
- A new copy of the library's file for each run, as `ab` makes.
- More builds, not more runs of one: they are what differs. Six to ten builds tell a mean within 0.2%.

### What it gives

The options are `-align-all-functions=6 -align-all-nofallthru-blocks=5`: each function begins at a multiple of 64 bytes, and
each block that nothing falls into at one of 32. The geometric mean over the 18 cases of `benches/cases.json`, against the mean of
the builds as they come: from the quickest build to the slowest, with how far apart they are (the standard deviation), and the
mean of the aligned ones with its standard error. Negative is less time.

| | Builds | As they come | Aligned, the mean | Aligned, the builds |
|---|---:|---:|---:|---:|
| Linux, Python, a document | 9 | −1.3 to +2.2% (1.1) | **−2.1%** ± 0.1 | −2.8 to −1.5% (0.3) |
| Linux, Python, its values | 9 | −2.4 to +1.4% (1.2) | **−2.5%** ± 0.2 | −3.1 to −1.9% (0.3) |
| Linux, Java, a document | 6 | −0.7 to +1.2% (0.7) | **−2.1%** ± 0.1 | −2.6 to −1.9% (0.3) |
| Linux, Java, JSON text | 24 | −3.9 to +4.2% (1.7) | **−0.7%** ± 0.3 | −3.1 to +3.3% (1.5) |
| Windows, Python, a document | 10 | −0.6 to +0.9% (0.6) | **−2.1%** ± 0.2 | −3.1 to −1.0% (0.7) |
| Windows, Python, its values | 10 | −0.9 to +1.1% (0.7) | **−1.3%** ± 0.2 | −2.9 to −0.5% (0.7) |
| Windows, Java, a document | 10 | −1.2 to +0.7% (0.7) | **−1.9%** ± 0.2 | −2.8 to −0.9% (0.7) |
| Windows, Java, JSON text | 10 | −2.1 to +3.0% (1.7) | **−1.4%** ± 0.3 | −3.5 to −0.4% (1.0) |
| M1, Python, a document | 6 | −0.3 to +0.9% (0.3) | −0.1% ± 0.1 | −0.2 to +0.2% |
| M1, Python, its values | 6 | −0.4 to +0.7% (0.2) | +0.6% ± 0.2 | +0.3 to +1.4% |
| M1, Java, a document | 6 | −1.2 to +2.0% (1.1) | +0.8% ± 0.4 | −0.5 to +2.0% |
| M1, Java, JSON text | 6 | −0.8 to +1.2% (0.7) | 0.0% ± 0.4 | −0.9 to +1.3% |

So two builds of one source are up to 3.8% apart over a document or values, and 8% over JSON text, on x86-64, before a change of
the source does anything. Aligned, they are closer under Linux (1.3%), and as far apart as they were under Windows. One case spreads
more than their mean: the regular expression over a long text by 22%, max and min by 13%. Aligned, the cases
that gain most, over a document or values, are that regular expression (6 to 7% under Linux, and nothing under Windows), max and min
(2 to 5%), a filter with an aggregate and the shipping rule (1 to 5%), and grouping (2 to 4%). None takes over 1.6% more.

**What each option gives**, in the Python package under Linux, nine builds of each with the same moves:

| | A document | Its values | Builds apart by | The module grows by | Compressed |
|---|---:|---:|---:|---:|---:|
| As it comes | | | 1.1, 1.2 | | |
| Functions at 64 | −1.7% | −1.4% | 0.8, 0.5 | 1.8% | 0.2% |
| Functions at 64, loops at 32 | −1.7% | −1.1% | 0.8, 0.5 | 2.8% | 0.6% |
| Blocks at 32 | −1.4% | −1.6% | 0.3, 0.5 | 13.5% | 4.8% |
| Functions at 64, blocks at 32 | −2.1% | −2.5% | 0.3, 0.3 | 14.8% | 4.9% |

Functions alone give two thirds of it for an eighth of the size, but the builds stay twice as far apart, and in Java they gave 1.4 ± 0.5%
over a document and nothing over JSON text. Blocks at 64 take twice the size, for the same.

**JSON text in Java stays apart**, and gains less. Its time follows the share of the operations that come from the cache, from 49%
in the slowest build to 79% in the quickest. Such an evaluation runs the reader, the evaluation, the writer and the JVM's own code, one
after another, more than the cache holds; what is left once each begins at a multiple of 64 is which of them share a set, and that no
alignment settles. mimalloc's code, which is C and which the options do not reach, is not the cause: its functions were at multiples of 64
in every build.

### What it costs

| | As it comes | Aligned | |
|---|---:|---:|---:|
| The C API's library, Linux | 5,770,368 | 6,677,632 | +15.7% |
| The C API's library, Windows | 5,749,760 | 6,578,688 | +14.4% |
| A JAR of the Linux library alone | 2,545,301 | 2,667,906 | +4.8% |
| The Python module, Linux | 4,174,032 | 4,791,248 | +14.8% |
| The Python module, Windows | 3,863,552 | 4,419,072 | +14.4% |
| The wheel, Linux | 1,723,514 | 1,799,922 | +4.4% |

Four of the JAR's seven libraries are for x86-64: 0.4 MB of its 16.

**A JVM's first evaluation took 10 to 16 ms more** under Linux, and not by the code: the library as it comes, with zeros after
its end, takes 245 ms at 6.08 MB and 261 at 6.26. The loader reads its copy again before it loads it (#14), by
`InputStream.transferTo`, in pieces of 16 KiB; past some 380 of them the JVM compiles what reads them, nine methods, in the middle of its
first evaluation. In pieces of 64 KiB it does not:

| | As it came | Aligned | Aligned, in pieces of 64 KiB |
|---|---:|---:|---:|
| Linux | 245.9 ms | 256.3 ms | 233.3 ms |
| Windows | 202.0 ms | 208.6 ms | 200.8 ms |

On the M1, whose library is not aligned, the pieces take it from 97.0 ms to 95.8. Python's import and first evaluation take the same.

### What is not aligned

- **ARM64**: the M1 has no cache of decoded instructions, gains nothing, and its libraries would grow by 15 to 17%.
- **The `jlens` command**: `jlens eval` takes the same (+0.8 ± 1.2% over a small input, +1.0 ± 1.0% over 1.2 MB of JSON), a process for one
  text, and it would grow by 16%.
- **The source distribution**, and `maturin develop`: these are options of LLVM's, not of `rustc`'s, whose names no version of Rust promises.
  In the release's builds, one that is gone is an error the same day; in a source distribution it would be the error of an
  installation, on someone else's machine and after the release, for 2% of the time. maturin's own setting for them (`rustc-args` in
  `pyproject.toml`) would give them to every architecture too.

The Ryzen (Zen 2) is the only x86-64 processor measured. Other AMD and Intel processors have such a cache too, of other sizes.

## #30: the walks after the parser, in Safari's engine

Before is `229cf9f2`, the commit under the item's. The engine is JavaScriptCore of macOS 27.3.1 on the M1, in its shell unless it says
otherwise. That of macOS 15, its build for x86-64 and V8 show none of this in the same searches.

### How they ran past its end

Each function of the module runs in an interpreter, then in a baseline compiler, which keeps every variable in the frame, and
then in an optimizing one, each at a moment of its own. The parser runs the most and gets there first. It finds room for a text of 990 levels
with its small frames, and the walks over the tree go as deep with the large ones. They look at the engine's stack too, by what they take of
the module's own, for each byte of which a look asks for 12 of the engine's:

| A level of | The engine's bytes | The module's, before | For each | The module's, after | For each |
|---|---:|---:|---:|---:|---:|
| The drop of the tree | 3,110 | 48 | 64.8 | (by its number) | |
| `process`: an object | 3,043 | 272 | 11.2 | 384 | 7.9 |
| a parenthesis | 2,978 | 192 | 15.5 | 304 | 9.8 |
| a condition | 2,824 | 128 | 22.1 | 240 | 11.8 |
| an operator | 1,905 | 144 | 13.2 | 256 | 7.4 |
| an array | 1,333 | 144 | 9.3 | 256 | 5.2 |
| a filter | 1,239 | 160 | 7.7 | 272 | 4.6 |
| a sign | 1,105 | 192 | 5.8 | 304 | 3.6 |
| `walk_mut` | 1,824 | 64 | 28.5 | 176 | 10.4 |
| `place_params` | 1,815 | 96 | 18.9 | 208 | 8.7 |
| `binds` | 975 | 48 | 20.3 | 160 | 6.1 |
| An evaluation, for comparison | 3,233 | 512 | 6.3 | 512 | 6.3 |

The drop looks by its number, every 10 levels, and asked for 1,536 bytes of this engine's a level. It asks for 3,072, and the 48 KiB of
every look, 288 here, hold the rest.

### How often

60 compiles of 990 levels in a new module, with the engine as it comes:

| | Before | After |
|---|---:|---:|
| The shell, 100 to 400 KiB of V8's stack left (six times as much here) | up to 9 of the 60 end in the engine's error; at 400, one in each of 6 processes | none, in 168 processes of 60 to 400 KiB |
| A page of WebKit's, the suite's new case | 16 of 16 pages | 0 of 16 |
| A worker of WebKit's, the same | 0 of 16 | 0 of 16 |
| The shell with a worker's stack and nothing around, 20 to 900 levels of seven forms | 0 of 350 processes | 0 of 350 |

So it took JavaScript with half of a page's stack in use, a text of hundreds of levels, and the module's first calls. The suite's older
cases on the stack ran with one compiler for the whole module, where the parser is the first to stop.

### How to find the next one

`--omgAllowlist=<file>` optimizes only the functions of a list, and the rest stay in the baseline compiler. With the parser's
alone on it, 32 kinds of call (what compiles, analyses, reads, writes and drops; the language service; a schema) ran over 18 forms of
text, or 4 of value, of 100, 400 and 990 levels, with 120 to 700 KiB left. What overflowed went on the list too, until nothing did: the four walks of
the table, and the drop. After the change none overflows, in 17,000 calls at the first round; nor with the walks in the interpreter, nor in
the three mixtures of macOS 15's engine. With looks that ask for five times V8's frames, where the package asks for six, none does either; for
four times, 13 of the 32 kinds do.

### The room of a level, and where not to put it

`stack::grow`, which runs each level of a recursion, takes 112 bytes of the module's stack there, never written, so that a new
walk written by the rules has them. The condition needs that much. Two traps:

- Inlined, the room is in the frame of whoever calls `grow`, though it calls it for one level in 16: `value::nest` gave them to every
  level of the walks over values, and the module's stack ended where rules nest 2,026 deep. They tell their depth by its number, and
  use `grow_natively`, which does nothing there and is `grow` itself natively: the code of the library and of the command is the
  same, byte by byte.
- `walk_on`, inlined for one child of a node and not for another, took two rooms a level.

The least that is left of the module's 4 MiB, in a transform of 990 levels at the end of a recursion, is 20,652 bytes, as before.

### What it costs, and what pays for it

`place_params` looks for the parameters of lambdas, and walked the tree of every text for them. It now runs only over a text that has a
lambda; the steps are counted as if it ran. Without that, a deep text took 19 to 23% more to compile in V8.

Compiling, in WebAssembly on the M1, the least of 6 to 8 rounds:

| | Node.js 24 | | Safari's engine | |
|---|---:|---:|---:|---:|
| The expressions of the benchmark, all | 72.2 → 70.9 µs | −1.8% | 50.8 → 51.1 µs | +0.6% |
| A filter | 4.18 → 4.09 µs | −2.1% | 3.13 → 3.08 µs | −1.8% |
| 300 parentheses | 137 → 150 µs | +9.1% | 313 → 357 µs | +14.1% |
| 300 arrays | 136 → 148 µs | +8.7% | 390 → 441 µs | +13.0% |
| A sum of 900 | 426 → 455 µs | +6.7% | 909 → 1,046 µs | +15.1% |
| 200 conditions | 146 → 148 µs | +1.1% | 297 → 319 µs | +7.5% |
| A path of 500 steps | 191 → 187 µs | −2.0% | 129 → 127 µs | −1.3% |

What costs is the looks, 7 to 10 µs each in V8: compiling the sum makes 12, where it made 8. An evaluation takes what it did.

Natively on the M1, compiling takes 2 to 5% less where there is no lambda (a path −3.1%, a filter with an aggregate −3.8%, a transform −4.9%), a
chain of 500 operators 7.2% less, and the same where there is one (±0.4%). In instructions: 8,059 → 7,842 for the path, 2,350,916 → 2,221,878
for the chain.

As many levels fit as before in V8's main thread and, within 1%, in a worker of 500 KiB. In that worker, before the engine optimizes the
module, 4 to 9% fewer: 653 parentheses where 696 did, a sum of 684 where 735, 855 filters where 936. The module is 834 KiB gzipped, 1 less.

## #22: the plan's code checked whole

Before is `v0.40.0` (`f36ff944`). After is `f621cce8` for the instructions and `cargo xtask ab`, and `e3405b87` for the packages
and the tables: between the two, only what an answer of `uses` says of itself changed (below), and the dependencies.

### What was checked

| | How | What it found |
|---|---|---|
| Every test program on the M1 | natively, 8 at a time, and built for Intel, 24 at a time (7,795 tests) | two timing tests of `reads`. One took the least of five tries, too few on a loaded machine, and tries up to 50 times now. The other compared nests of different kinds, of which one does more: 3.5 times the time under load, over the bound of 3. Each is now compared with itself, under fewer levels. The final code passes all of them |
| Each property and test in a release build at 100,000 cases, some at more | 1,857 processes on the M1, 845 s | an answer of `uses` that left paths out without a word (below); a test of a regular expression's limits that held in a debug build alone |
| `jlens-schema`'s reader and typing | four properties of the reader at 1.6 to 3.2 million cases, and the suites of references, results and robustness at 48,000 to 960,000, 628 s | nothing |
| The memory with every limit on, and that of `$eval` | 5 processes of 1,000 cases each, in release | nothing |
| The nine fuzz targets | twice 100 s each, in WSL | nothing |
| The differential, and that of regular expressions | 20,000 cases each, seed 41022 | no difference, but nine patterns of V8's known bugs |
| The package in Safari's engine | Node.js's suite, its shell, a page and a worker of WebKit's, the search of #30 | nothing: the worker fails where it did |
| 3,366 expressions in both versions, by jsonata-js | the results and the errors' codes, places and tokens | each difference is jsonata-js's answer now, or one that `compatibility.md` has |

A property that looks at the peak of the process's memory says nothing after tens of thousands of cases: that of `$eval` failed
after 33,312, by what the allocator kept of those before. Alone in a new process none of its 16 forms, at 4 MB, takes the process
past 106 MiB, where 0.40.0 took 64 to 192, and after 3,000 cases it holds 92 to 106 MiB, where 0.40.0 held 256.

### An answer that lacked paths without a word

Where all that an expression reads of a schema is more than an answer may hold, #29 takes the nearest places instead, and `$` says
that not all are listed. The nearest may be fewer, as of the positions of tuples that are read alike one stands for the others,
and another is met first. Then they could fit, and the answer did not say so: `changes` would have told as removed a path that the
other version still had. `$` has the digest of the schema there too now. The property that compares a cut answer with the whole
one met it after 90,000 cases; at the real limit, 256 MiB, it takes a schema of tuples that passes it by little.

### The instructions of an evaluation

Counted by callgrind under Linux on x86-64, an evaluation being the difference between 300 and 900 of them. Between 20 and 40, a
case of 3,000 instructions moves by up to 7% from one run to the next.

| Case | `evaluate` | Against a `Document` |
|---|---:|---:|
| regex | −24.5% | −29.0% |
| number formatting | −22.7% | −24.1% |
| sort + map | −12.9% | −14.0% |
| strings | −10.2% | −14.1% |
| recursion | −2.2% | −2.2% |
| path | +1.0% (31) | +1.8% (29) |
| index into 10,000 items, index in a variable | −0.0, +0.2% | +0.8, +0.9% (33, 47) |
| the other ten | −1.1 to +0.1% | −1.2 to −0.1% |

The 30 to 50 instructions more are once for each evaluation, however much it does.

### How the release was measured

On the M1, idle (macOS 27, thermal pressure nominal at each step), with Rust 1.101, Node.js 24.23, Python 3.14.11 and OpenJDK
25.0.5.1. Both versions were built that day by the same compiler, each with its own `Cargo.lock`. x86-64 is #31's.

A figure of the page is not one to compare with. `Document::from_serialize` read 10.8 µs where the page of 0.40.0 has 9.3, 16%
more, and no change of the plan touches it: 0.40.0 built again takes 10.9. Three runs of each, in turns, both as they come and
aligned, and the instructions counted under Linux (141,896 and 141,728) say the same.

### Natively

`cargo xtask ab v0.40.0 f621cce8`, ten rounds, the median:

| Case | `evaluate` | | `document` | | `source` | |
|---|---:|---:|---:|---:|---:|---:|
| | aligned | as it comes | aligned | as it comes | aligned | as it comes |
| path | +2.8% | +0.8% | +6.5% | +3.8% | +1.7% | +1.8% |
| names over items | +0.5% | −1.3% | +4.1% | −3.9% | −0.3% | −1.4% |
| filter + aggregate | −0.6% | −2.2% | −1.7% | −4.0% | +0.2% | +0.1% |
| group-by | −1.1% | −1.1% | −0.3% | −2.9% | +0.2% | −0.2% |
| sort + map | −13.8% | −15.3% | −14.5% | −16.3% | −11.1% | −11.8% |
| strings | −11.9% | −12.1% | −15.7% | −16.3% | −8.5% | −7.7% |
| regex | −30.0% | −31.4% | −34.9% | −35.9% | −26.9% | −26.6% |
| number formatting | −23.3% | −25.1% | −25.1% | −27.8% | −18.2% | −19.5% |
| object constructor | −0.3% | +0.1% | −0.7% | −0.5% | +0.2% | +1.1% |
| transform | −1.5% | −1.0% | −2.3% | −1.2% | −1.8% | +0.5% |
| recursion | 0.0% | −0.4% | 0.0% | −1.4% | +0.7% | +0.7% |
| shipping rule | 0.0% | −1.1% | 0.0% | −3.2% | +0.7% | +0.5% |
| index into 10,000 items | +0.2% | 0.0% | +1.6% | +0.7% | −0.4% | +2.4% |
| index in a variable | −0.2% | −1.6% | +2.1% | 0.0% | −0.5% | +0.2% |
| regex over a long text | +0.8% | −2.0% | +2.5% | −2.0% | +0.9% | −0.3% |
| distinct items | −1.0% | +0.8% | −1.0% | −3.0% | −0.7% | +1.3% |
| max and min | −0.2% | +0.6% | −1.2% | −4.7% | +0.7% | +0.4% |
| tuples | +0.8% | −0.8% | +0.9% | −1.4% | +1.3% | +0.9% |
| host function: number | −6.7% | −5.3% | −8.6% | −7.7% | −4.7% | −3.8% |
| host function: text | −5.0% | −5.8% | −7.0% | −5.5% | −4.3% | −3.8% |
| host function: object | −0.4% | −2.0% | −0.7% | −2.9% | −0.4% | −0.4% |
| host function: long list | −0.7% | −1.8% | −1.8% | −4.2% | +0.6% | +0.6% |
| host function: callback | +2.0% | −0.8% | +1.1% | −0.3% | +2.1% | −2.2% |
| 2,000 rules in a row | −13.9% | −17.1% | −18.7% | −19.9% | −14.1% | −14.2% |
| 2,000 rules in turn | −12.5% | −15.5% | −17.1% | −18.5% | −13.1% | −12.4% |
| All, the geometric mean | −5.0% | −6.1% | −5.9% | −7.7% | −4.1% | −4.1% |

- What takes less is what the plan changed: a call of a function with a signature (#12), which regular expressions, number
  formatting, `sort + map` and `strings` make for each item, and the three bindings of each rule.
- `customer.name` against a `Document` takes 4 to 7 ns more, 108 → 115 aligned and 106 → 110 as it comes, for 29 instructions
  more. No commit alone has them: they are the looks at the limits (#11) and at the room of the stack (#30), once for each
  evaluation. The least of the evaluations through a variable of a document, 150 → 157 ns, has them too.
- `names over items` against a `Document` is +4.1% aligned and −3.9% as it comes: placement.
- `tuples`, 3.6% more in the page's table than in that of 0.40.0, takes the same in this comparison: placement again.

A schema's load (`--mode schema`), aligned: 2,000 definitions 32.1 → 24.3 ms (−24.3%), 300 branches 26.4 → 26.1 (−1.1%), 100
documents 13.8 → 9.71 (−29.7%).

### The packages

Python by `python.py ab`, the mean of two comparisons of five rounds; WebAssembly by `compare.mjs`, the median of four runs of
each module in turns:

| Case | Python, its values | A `Document` | WebAssembly, `evaluate` | `evaluateJson` | `evaluateDocument` | jsonata-js, the control |
|---|---:|---:|---:|---:|---:|---:|
| path | −7.9% | −9.5% | −12.0% | −0.1% | −14.3% | 0.0% |
| names over items | −4.8% | −0.1% | −0.2% | −0.8% | −5.4% | 0.0% |
| filter + aggregate | −4.5% | +0.9% | +1.5% | −0.3% | −1.3% | −1.1% |
| group-by | −2.2% | −1.1% | +0.9% | +0.1% | −0.1% | +2.4% |
| sort + map | −13.2% | −13.9% | −7.5% | −7.1% | −11.5% | −0.3% |
| strings | −10.6% | −14.7% | −3.2% | −3.7% | −9.8% | −0.6% |
| regex | −25.0% | −33.0% | −19.8% | −13.5% | −28.1% | −0.6% |
| number formatting | −19.9% | −26.0% | −14.5% | −2.3% | −19.2% | −0.8% |
| object constructor | −1.4% | −2.5% | +0.6% | +1.9% | +0.6% | −1.2% |
| transform | −3.8% | −5.2% | −0.2% | +1.2% | −0.5% | −1.5% |
| recursion | −1.4% | +1.2% | −4.2% | −4.0% | −4.7% | −3.8% |
| shipping rule | −1.2% | −0.4% | +0.7% | −0.4% | +0.2% | −0.9% |
| index into 10,000 items | −10.1% | −11.2% | −11.1% | +0.4% | −15.0% | −3.7% |
| index in a variable | −11.6% | −13.1% | −10.4% | +0.4% | −16.7% | −0.2% |
| regex over a long text | −4.0% | −4.4% | −3.3% | −3.4% | −3.0% | 0.0% |
| distinct items | −4.8% | −3.0% | +0.2% | −0.6% | −2.7% | +0.1% |
| max and min | −2.1% | +0.6% | +0.9% | −0.2% | −0.6% | −0.3% |
| tuples | −3.0% | −2.2% | −0.7% | −0.9% | −2.2% | −0.9% |
| All, the geometric mean | −7.6% | −8.2% | −4.8% | −1.9% | −7.8% | −0.8% |

- The smallest evaluations of the packages take less, as mimalloc 3.7.3 does (#5): 0.04 µs of each call from Python.
- jsonata-js, the control in the same process, is within 1.5% but in `recursion`, `index into 10,000 items` and `group-by`.

Java by `cargo xtask java-compare ab`, five rounds of each JAR in turns (three for the rules that filter a list), the median:

| | Rows | Geometric mean | From, to |
|---|---:|---:|---|
| The eighteen cases, from a `Document`, from its text, from Java objects and from theirs | 72 | −4.8% | −32.4% (`regex`, `Document`), +3.3% (`names over items`, `Document`) |
| The spike's documents, the same four ways | 40 | −4.1% | −16.1% (`$count(items)`), +4.1% (`$sum(items.price)`) |
| 2,000 rules, in a row and in turn | 4 | −18.1% | against a `Document` 1.56 → 1.20 µs in a row and 1.77 → 1.44 in turn; objects 2.92 → 2.43 and 3.49 → 3.01 |
| The same on 1, 2, 4 and 8 threads, evaluations a second | 16 | +21.8% | +7.9%, +31.5% |
| 49 rules that filter a list of 1, 19 or 141 items, with a Java function called for each item and without | 6 | −26.4% | −17.2%, −36.8% |
| The same rules as the tasks of a pool of 1 to 200 threads, and of virtual ones | 75 | −22.3% | −12.0%, −34.3% |
| `$sum(items.price)` of a text on 1 to 8 threads and 1,000 virtual ones, evaluations a second | 10 | +0.3% | within what the runs differ |

`$sum(items.price)` against a `Document` of 1,000 items is the one row that rose by more than its runs differ, 7.63 → 7.94 µs. The
native programs say what it is, seven rounds on new copies of each: 3.3% less as they come, and 3.6% more aligned. So do two
others that walk a list for a field, `$sum(items.id)` (−3.2 and +3.9%) and `names over items` (−3.0 and +4.3%): where the loop
falls, which takes 7.5 ns an item.

The table of the page takes the faster of two JVMs. They were up to 10% apart where a time is over a microsecond (`object
constructor`, 54.2 and 59.7), and more under it (`path` 0.20 and 0.30, the index into 10,000 items 0.32 and 0.41). Both other
engines ran in the same JVMs: jsonata-java within 11% of its columns, and 9% under them in evaluations a second;
jsonata-jvm-compiler within 5%, but `strings` (7.4 → 6.0 µs) and the index in a variable, 35 µs in both JVMs, as in those of 0.38
and 0.40, where its column has 6.8.

### The other engines

Only `jsonatapy` had a new version, 2.3.5 of 2026-12-23. It takes 28 to 53% less time than 2.3.4 on eleven of the eighteen cases
over Python's values, and 19 to 70% less on nine over its converted input. It reads a field of a whole list of dicts in one call,
runs more forms of a path in its bytecode, and adds a list of numbers up in one pass. jlens led on fifteen cases over Python's
values and leads on eleven; over a `Document` on sixteen, and on fourteen.

| µs | jsonatapy 2.3.4 | 2.3.5 | jlens 0.40.0 | 0.41.0 |
|---|---:|---:|---:|---:|
| path | 0.5 | 0.4 | 0.5 | 0.5 |
| names over items | 15.3 | 8.3 | 14.3 | 13.6 |
| filter + aggregate | 61 | 34 | 39 | 37 |
| group-by | 90 | 54 | 68 | 66 |
| sort + map | 295 | 139 | 174 | 152 |
| max and min | 57 | 28 | 39 | 38 |
| max and min, converted once | 37 | 11.0 | 12.6 | 12.6 |

Its `max and min` over Python's values took 26 µs in one run of three and 37 in the others, and 27.4 to 27.6 in four more made for
it: the page has the median of all seven for each of its cases, and of three for jlens, whose runs agreed.

jlens's Python package looks each field up in one dict at a time, a call of the core's for each, 200 of them in `names over
items`. The WebAssembly package is given the items of a list with the fields the expression reads of them, in one call, by what
`reads` knows. Doing so in Python is a candidate for 0.42.

### Many rules in turn

The program of `cargo xtask ab` with `mimalloc`, over 2,000 to 16,000 rules of the shape of `cases.json`; nanoseconds a rule, the
median of three rounds in turns:

| Rules | In a row, 0.40.0 | 0.41.0 | | In turn, 0.40.0 | 0.41.0 | |
|---:|---:|---:|---:|---:|---:|---:|
| 2,000 | 1,301 | 1,109 | −14.8% | 1,401 | 1,228 | −12.3% |
| 4,000 | 1,296 | 1,111 | −14.3% | 1,939 | 1,749 | −9.8% |
| 8,000 | 1,307 | 1,109 | −15.1% | 2,172 | 2,020 | −7.0% |
| 16,000 | 1,299 | 1,111 | −14.5% | 2,272 | 2,135 | −6.0% |

What a rule takes to run is 0.14 to 0.19 µs less, however many there are. What it takes to be read again, once they no longer fit
in the caches, is what it was, 1.0 µs with 16,000, and is now half of the time: the set of rules of 0.42 is what runs fewer of
them.

### The language service's everyday answers

The program of #29, both versions in one, built anew with the project's versions, the medians of 21 rounds and twice, over the 77
answers that say the same in both:

| | Answers | #29 | Now, twice |
|---|---:|---:|---:|
| Warnings | 21 | +12.0% | +7.6, +8.6% |
| Completions | 25 | +0.6% | +0.1, +0.4% |
| Hovers | 3 | 0.0% | −1.5, −0.8% |
| `uses` | 4 | +32.0% | +26.6, +30.6% |
| Lists of fields | 3 | −3.9% | −4.4, −4.0% |
| Loads | 9 | −18.4% | −18.8, −18.4% |
| Compiling | 4 | −10.0% | −12.9, −13.0% |
| An inference from 50 samples | 1 | +8.5% | +9.3, +9.1% |
| All, with the schemas written back | 77 | +2.0% | −0.1, +0.5% |

None is worth looking for. `uses` takes 0.2 µs more for `customer.name` (0.72 → 0.92) and 1.6 for `$` over the store's order (4.42
→ 5.97), some 0.1 µs a path, by the table of #29 half of it #19's and half #29's; the warnings of the guide's rule 3 (36.5 →
39.6), and of one of twenty variables 7 (81.8 → 89.0). An editor asks once for each key, and an application once for each
expression that it keeps.

Two answers of `uses` are much shorter than in 0.40.0, by what #16 and #28 decided, and are not in the table: 12 paths for `$`
over Zarf's schema, 660 before, and 4 for a glossary's, 17 before. Each tells what a value is by an `if` with its `then`, or by a
branch, that some values need not meet: 0.40.0 told it of all of them. Completion and the list of fields have it still, as what
some of the values have.

In WebAssembly, by the program of #28, five processes of each module in turns, twice, in milliseconds:

| | 0.40.0 | 0.41.0 | |
|---|---:|---:|---:|
| Loading 2,000 definitions | 67.6 | 64.6 | −4.5% |
| Loading 300 branches | 51.5 | 54.4 | +5.6% |
| Loading 60 definitions | 1.97 | 1.89 | −4.4% |
| A diagnosis | 0.045 | 0.056 | +23.4% |
| A completion | 0.058 | 0.070 | +19.4% |
| A hover | 0.051 | 0.042 | −17.9% |
| The list of the fields | 0.892 | 0.911 | +2.1% |
| `uses` | 0.052 | 0.056 | +8.6% |
| Inferring from 300 samples | 1.11 | 1.25 | +12.3% |

There the crate is optimized for its size since #16, for a module that is within its budget.

### The sizes

| | 0.40.0 | 0.41.0 |
|---|---:|---:|
| The `.wasm`, gzipped (its limit is 840) | 791 KiB | 834 KiB |
| `jlens.global.js`, gzipped | 1,129 KiB | 1,170 KiB |
| The JAR | 14.0 MB | 16.4 MB |
| A wheel for an Apple M1 | 1.49 MB | 1.59 MB |

The archives of the command, those of CI's run of `f621cce8`, are 11 to 14% larger. In the JAR, the libraries for ARM64 are 13.5
to 15.4% larger, those for x86-64 18.3 to 21.4%, as they are aligned (#27, 0.4 MB of the 2.4), and the classes 18.8%.

## #31: the release on x86-64

On the Ryzen, left idle (2026-12-31), `v0.40.0` (`f36ff944`) against `cdf8a2b5`, whose code is the one that #22 measured on the M1.
Rust 1.101.0, Windows 11, Ubuntu 26.04 under WSL 2 and Python 3.14.11; one measure at a time, as two at once take 8% more there.
No evaluation has a regression. The load of 300 branches had one, corrected below.

### Natively

`cargo xtask ab v0.40.0 cdf8a2b5` under Windows, ten rounds, the median; aligned, the mean of two comparisons:

| Case | `evaluate` | | `document` | | `source` | |
|---|---:|---:|---:|---:|---:|---:|
| | aligned | as it comes | aligned | as it comes | aligned | as it comes |
| path | +0.9% | 0.0% | +3.3% | +1.6% | +0.5% | −2.5% |
| names over items | +4.2% | +1.9% | +0.6% | +1.4% | +5.3% | +1.2% |
| filter + aggregate | +1.4% | −2.4% | +0.9% | −1.6% | +2.0% | −1.4% |
| group-by | −1.4% | −1.2% | −0.6% | −2.8% | −0.9% | −3.0% |
| sort + map | −15.2% | −17.0% | −17.0% | −18.7% | −14.8% | −15.7% |
| strings | −11.7% | −14.6% | −18.5% | −20.3% | −10.9% | −13.0% |
| regex | −8.8% | −10.3% | −9.9% | −11.4% | −8.6% | −9.2% |
| number formatting | −29.9% | −30.8% | −32.0% | −35.0% | −27.1% | −27.9% |
| object constructor | +0.3% | −2.4% | +1.9% | −1.1% | +1.4% | −2.3% |
| transform | +1.2% | −1.4% | +2.0% | +2.7% | +0.9% | −1.8% |
| recursion | −3.3% | −4.5% | −3.4% | −4.5% | −2.5% | −4.4% |
| shipping rule | +2.5% | +0.5% | +0.4% | −1.2% | +1.1% | −0.8% |
| index into 10,000 items | +1.8% | −0.7% | +2.2% | +1.1% | +2.0% | +0.2% |
| index in a variable | +2.8% | +0.3% | +3.6% | +0.4% | +1.9% | +1.1% |
| regex over a long text | −0.5% | +1.7% | +0.8% | +3.3% | +0.7% | +2.8% |
| distinct items | +4.2% | −0.1% | −4.2% | −4.2% | +2.2% | +0.2% |
| max and min | +0.5% | +0.4% | +1.6% | −2.1% | +1.9% | +0.3% |
| tuples | +0.8% | +0.4% | +0.3% | −0.1% | +0.1% | −1.2% |
| host function: number | −3.8% | −7.0% | −4.7% | −6.5% | −3.8% | −4.9% |
| host function: text | −2.0% | −5.2% | −4.2% | −4.9% | −3.0% | −2.8% |
| host function: object | +0.3% | −2.0% | +0.2% | −3.4% | +0.2% | −0.6% |
| host function: long list | +1.6% | +0.4% | +0.1% | −5.0% | +0.6% | −1.2% |
| host function: callback | +2.1% | −0.4% | +0.9% | +1.3% | +1.4% | +0.8% |
| 2,000 rules in a row | −20.2% | −19.9% | −24.4% | −24.4% | −17.6% | −18.1% |
| 2,000 rules in turn | −18.4% | −20.4% | −23.7% | −24.0% | −16.4% | −17.2% |
| All, the geometric mean | −4.1% | −5.8% | −5.5% | −7.0% | −3.7% | −5.2% |

The same programs, aligned, with `mimalloc` on both sides, which leaves Windows' heap out; and the instructions of an evaluation
under Linux, by `perf stat`, the difference between 300 and 900 of them, in the program of `cargo xtask ab` itself. #22 counted the
first eighteen cases, in two of the modes:

| Case | `mimalloc`: `evaluate` | `document` | `source` | Instructions: `evaluate` | `document` | `source` |
|---|---:|---:|---:|---:|---:|---:|
| path | −5.0% | +1.6% | −1.7% | +1.1% | +1.3% | +0.9% |
| names over items | −0.4% | +0.4% | +3.8% | −0.2% | −0.1% | +0.1% |
| filter + aggregate | +0.5% | −3.0% | +0.9% | −0.5% | −1.1% | +5.3% |
| group-by | −1.2% | −1.0% | −0.3% | −0.8% | −1.3% | −0.7% |
| sort + map | −12.2% | −13.4% | −11.7% | −13.1% | −13.9% | −11.5% |
| strings | −7.9% | −10.4% | −5.8% | −10.8% | −13.9% | −6.2% |
| regex | −23.8% | −26.1% | −22.7% | −24.5% | −29.0% | −21.4% |
| number formatting | −22.1% | −23.7% | −20.2% | −22.6% | −23.9% | −19.2% |
| object constructor | −3.2% | −3.6% | −0.2% | −0.8% | −1.0% | −0.6% |
| transform | −0.6% | −0.8% | −0.9% | −1.1% | −1.1% | −0.7% |
| recursion | −2.7% | −3.3% | −3.2% | −2.2% | −2.2% | −2.1% |
| shipping rule | −0.7% | −2.5% | +1.4% | −0.4% | −0.5% | +0.1% |
| index into 10,000 items | −3.2% | −0.2% | +1.1% | 0.0% | +0.8% | +0.2% |
| index in a variable | −4.5% | +0.5% | −0.9% | +0.2% | +0.9% | +0.4% |
| regex over a long text | −0.5% | −0.2% | −1.1% | −0.3% | −0.2% | −0.3% |
| distinct items | −3.1% | −0.9% | −1.0% | −0.5% | −0.5% | −0.5% |
| max and min | −2.7% | −2.0% | +2.7% | −0.3% | −1.0% | 0.0% |
| tuples | −0.7% | −1.0% | 0.0% | −0.3% | −0.8% | −0.3% |
| host function: number | −7.6% | −12.2% | −5.8% | −7.1% | −8.5% | −5.9% |
| host function: text | −3.2% | −9.0% | −4.1% | −5.1% | −6.1% | −4.2% |
| host function: object | +0.8% | −2.4% | −0.3% | −0.5% | −3.4% | −2.0% |
| host function: long list | −3.0% | −10.2% | −2.3% | −0.2% | −1.5% | −0.3% |
| host function: callback | +5.1% | +3.3% | +2.4% | +0.5% | +5.0% | +1.7% |
| 2,000 rules in a row | −13.4% | −14.8% | −12.2% | −15.3% | −24.4% | −13.5% |
| 2,000 rules in turn | −13.3% | −14.2% | −11.3% | −15.3% | −25.5% | −13.5% |
| All, the geometric mean | −5.4% | −6.3% | −4.0% | −5.1% | −6.6% | −4.0% |

- `regex` takes 9 to 11% less with Windows' heap, and 23 to 26% less with `mimalloc`, for 21 to 29% fewer instructions. Under Linux it
  takes 20 to 28% less from Python: what holds it back is that heap.
- `customer.name` against a `Document` takes 4 to 9 ns more, 243 → 251 aligned, for 21 instructions: what the M1 showed.
- `filter + aggregate` by `source`, and `host function: callback`, run up to 5% more instructions. All that is more is of glibc's
  allocator (`_int_malloc`, `_int_free_merge_chunk`), which takes its longer way for five blocks fewer; jlens's own functions run
  fewer instructions, 2.7% for the call back. That case alone, twenty rounds, takes 1 to 2% more with Windows' heap and 2 to 5% with
  `mimalloc`, 10 to 17 ns for each of its 200 calls, as #4 found it.
- What else reads over 3% more somewhere does not in the other layout with the same heap: `names over items`, `distinct items`,
  `index in a variable` and `regex over a long text`, none with 1% more instructions; and `recursion`, which as it comes, with
  `mimalloc`, reads 3 to 4% more for 2% fewer.

### Python under Linux

`python.py ab` over both versions' wheels, their code aligned as that of 0.41's is (#27), five rounds, the mean of two comparisons,
which marked no case as slower:

| Case | Its values | A `Document` |
|---|---:|---:|
| path | −0.9% | +3.0% |
| names over items | −1.6% | −0.6% |
| filter + aggregate | −1.8% | −3.8% |
| group-by | −2.0% | −0.6% |
| sort + map | −8.9% | −11.7% |
| strings | −7.6% | −12.4% |
| regex | −20.5% | −27.6% |
| number formatting | −17.1% | −22.6% |
| object constructor | −3.1% | −0.8% |
| transform | −1.9% | −1.0% |
| recursion | −0.8% | −0.4% |
| shipping rule | +0.4% | +0.8% |
| index into 10,000 items | +0.1% | 0.0% |
| index in a variable | −1.6% | +0.4% |
| regex over a long text | +0.9% | +0.6% |
| distinct items | −1.5% | +0.5% |
| max and min | −1.1% | −6.9% |
| tuples | +0.3% | +1.5% |
| All, the geometric mean | −4.0% | −4.9% |

### Many rules in turn

As #22's table: the program of `cargo xtask ab` with `mimalloc`, as it comes, ten rounds in turns; nanoseconds a rule, the median:

| Rules | In a row, 0.40.0 | 0.41.0 | | In turn, 0.40.0 | 0.41.0 | |
|---:|---:|---:|---:|---:|---:|---:|
| 2,000 | 2,844 | 2,414 | −15.1% | 2,996 | 2,564 | −14.4% |
| 4,000 | 2,812 | 2,418 | −14.0% | 3,803 | 3,414 | −10.2% |
| 8,000 | 2,833 | 2,411 | −14.9% | 4,024 | 3,628 | −9.8% |
| 16,000 | 2,817 | 2,411 | −14.4% | 4,229 | 3,830 | −9.4% |

A rule takes 0.39 to 0.43 µs less, however many there are. The page had 3.0 and 3.7 µs there for 0.40.0, in a row and in turn, by the
probe of 0.40 #44; this program reads 2.8 and 3.0 for the same version, so that the page's two versions are not to be compared.

### The load of many branches

| 300 branches of 30 fields each | 0.40.0 | `cdf8a2b5` | Corrected | Against `cdf8a2b5` | Against 0.40.0 |
|---|---:|---:|---:|---:|---:|
| Windows, aligned | 59.4 ms | 65.3 ms | 62.1 ms | −5.3% | +4.4% |
| Windows, as it comes | 60.6 | 65.3 | 61.5 | −6.0% | +1.5% |
| The same with `mimalloc`, aligned | 41.3 | 43.6 | 40.8 | −6.2% | −1.2% |
| The same with `mimalloc`, as it comes | 41.5 | 44.1 | 41.3 | −6.6% | −0.4% |
| Linux, aligned | 41.6 | 45.0 | 42.1 | −7.1% | +1.1% |
| Linux, as it comes | 42.2 | 45.5 | 43.0 | −5.4% | +1.7% |
| The M1, aligned | 26.6 | 25.7 | 24.0 | −7.4% | −9.6% |
| The M1, as it comes | 26.3 | 25.5 | 24.0 | −7.7% | −8.5% |
| Instructions, Linux | 375 M | 308 M | 298 M | −3.3% | −20.6% |
| Allocated by one load | 99.1 MB | 154.7 MB | 106.9 MB | −30.9% | +7.9% |
| The most that the process held, Linux | 50.9 MiB | 58.8 | 55.7 | −5.2% | +9.6% |
| Page faults of twelve loads, Linux | 19,878 | 65,010 | 45,498 | −30.0% | +128.9% |

Uncorrected, it took 8.7 and 9.7% more than 0.40.0 aligned, 6.7% as it comes, and 6.0 and 5.2% with `mimalloc`, which the `jlens`
command has.

This load waits for memory on the Ryzen, where the quarter of its instructions that #16 took saved no time, and #28 keeps for each
of its 9,000 fields what some of the values have. On the M1 the one paid for the other. A shape has 568 bytes, and `dhat` tells who
allocated the 155 MB:

- **The shapes that the branches give a field**, five for each here, were put in a list that grew from nothing, to four and then to
  eight: 64 MB, and 60 in 0.40.0. The list has the room that it needs now.
- **The drop of a schema** moves the shapes inside to a list, so that a deep one takes no more of the stack, but for those that hold
  no others. With what some of the values have, each field holds others: the 9,000 were moved, 5 MB, to a list that was allocated
  thirteen times as it grew, 19 MB in all. A shape is moved now where one that it holds has others in turn, and drops where it is
  if none has.
- What waits beside each field until the load ends, 29 MB, is what #28 added. It stays.

The other two loads do not change by it (−2.9 to +1.3%). Against 0.40.0, corrected:

| | 2,000 definitions | 300 branches | 100 documents |
|---|---:|---:|---:|
| Windows, aligned and as it comes | −17.1, −18.6% | +4.4, +1.5% | −18.0, −18.5% |
| The same with `mimalloc` | −25.6, −25.9% | −1.2, −0.4% | −29.6, −29.2% |
| Linux | −24.1, −24.6% | +1.1, +1.7% | −30.5, −29.4% |
| The M1 | −25.1, −24.3% | −9.6, −8.5% | −29.7, −31.1% |

In WebAssembly, on the M1, 300 branches take 3.6 to 5.4% more than in 0.40.0, from 5.4 to 7.5, and 2,000 definitions 4% less. The
module has 845 bytes more, and is at 835 of its 840 KiB.

### A key that an option holds

`Document::from_serialize` promises what `serde_json::to_value` gives, and has a serializer of its own for the keys of a map.
`serde_json` 1.0.158 takes `Some("a")` for the key `a` in `to_value`, as `to_string` already did; jlens refused it, whatever version an
application had. Such a key goes through `to_value` now. The test compares both over keys that `Some` holds: it passes with the
lock's 1.0.157, which refuses them, and with 1.0.158's two changes written over it by hand, where the code before fails.

### The dependencies still inside their three days

Read, and not run, on 2026-12-31. None changes what an evaluation does. Of those that #22 left, an evaluation runs `serde_json` alone.

| | Out for three days on | What changes | Who has it |
|---|---|---|---|
| `serde_json` 1.0.158 | 01-02 | the key above; a deserializer used again after `recursion limit exceeded` has its levels back | all |
| `bitflags` 2.13.4 | 01-03 | its parser and its macro | `rustix`, for the stack's bounds on musl, and tests |
| `smallvec` 1.16.8 | 01-03 | what is unsound in some of its methods | `url`, of the tests of `jlens-lsp` |
| `syn` 3.0.15, `thiserror` 2.0.28 | 01-03 | what a macro parses and writes | the build |
| `wasm-bindgen` 0.2.132, `js-sys` 0.3.109 | 01-03 | a comparison is gone; the glue is the same | the WebAssembly package, whose tool has to be of that version |
| `minimatch` 11.0.31 | 01-01 | a pattern that takes long (GHSA-j45f-28x4-x885, low) | the VS Code extension, which compiles none |
| `rust:1.101.0-alpine`, `manylinux_2_28:2026.12.31-1` | 01-01, 01-03 | the images' packages | what builds the Linux wheels and the JAR's libraries |
| `install-action` 2.91.15 | 01-03 | the versions of the tools that it installs | CI |
