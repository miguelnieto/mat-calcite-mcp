# hprof-indexer (experiment)

An experiment: can a parser written in Rust build Eclipse MAT's index files for a large HPROF heap dump clearly faster
than the server's `--parse` (Java, see [Index a large dump from the command line](../README.md#index-a-large-dump-from-the-command-line))?

It reads the dump as MAT's HPROF parser does and writes the index files MAT writes on a first open, **byte for byte
the same**: `idx`, `o2c`, `a2s`, `o2hprof`, `outbound`, `inbound`, `domIn`, `domOut`, `o2ret` and `threads`. With
`--model` it also writes a model file (`rsmodel`, described in `src/model.rs`): the classes, the GC roots, the threads,
the histogram of the unreachable objects and the retained size of each class's instances. From that file the server's
`--parse --rust` writes the master `.index` with MAT's own code, and `i2sv2.index`, which are also the same as MAT's.

## Run

Through the server, which writes the master index and checks that MAT opens the dump from the files:

    cargo build --release
    java -jar mat-calcite-mcp.jar --parse --rust ./target/release/hprof-indexer /path/to/dump.hprof

`--rust` is experimental and not in the server's README. A dump the Rust indexer does not handle (see below) goes to the
Java `--parse`.

On its own:

    ./target/release/hprof-indexer /path/to/dump.hprof [--out PREFIX] [--model] [--report] [--threads N]
        [--low-memory] [--no-memory-check]

The files go next to the dump, with MAT's names, unless `--out` gives another prefix. It prints each phase with its
time and memory. Exit status: 0 done, 1 error, 2 usage. Status 3 means a dump this program does not handle but MAT's
own parser may handle. Status 4: not enough memory or disk, found before the work that needs them.

Memory and disk (`src/lowmem.rs`): once the first pass has counted the objects, it checks that the disk of the index
files has about 60 bytes per object free, and that the memory available (`MemAvailable`, and what the control groups'
limits leave, counting the dump's pages as free) covers about 80 bytes per object. If not, it stops with what is
missing. `--low-memory` lets it go on when the free swap makes up the rest: slower, but it finishes, with the same
files (1.7 GB randomly linked dump held to 1 GB by a cgroup: 29 s instead of 19 s, with zram swap). A mode with the
large arrays in mapped files of their own was tried and dropped: the system writes such pages back early (here past
256 MB of dirty pages), and the arrays, changed at random, were written many times over (25 GB in a phase that holds
2 GB, over ten minutes instead of seconds); swap writes a page only when the memory is needed. `--no-memory-check`
skips the check. For tests, `HPROF_INDEXER_TEST_MEMORY` and `HPROF_INDEXER_TEST_SWAP` (bytes) stand for what the
system says.

On Linux it asks for huge pages for its large arrays (see `src/huge.rs`), which makes its random reads faster;
`HPROF_INDEXER_HUGE_PAGES=0` turns that off.

`bench/compare.sh` indexes a dump with the Java `--parse` and with `--parse --rust`, then compares the files:

    bench/compare.sh ../server/build/distributions/executable/mat-calcite-mcp.jar dump.hprof /tmp/work -Xmx7g

`bench/check.sh` indexes a dump again with `--parse --rust` and compares the files with those of an earlier
`compare.sh` run, without running the Java `--parse` again.

`bench/MakeDump.java` writes benchmark dumps of an orderly or a randomly linked heap:

    java -Xmx6g bench/MakeDump.java orderly 40 target/bench/orderly40m.hprof

The server's tests (`./gradlew :server:testOSGi`) also index the sample dump and a dump of the test JVM with
`--rust`, and compare everything with MAT's own parse: the files byte for byte, then every class, GC root, thread and
object of the two snapshots. They use `target/release/hprof-indexer` (or `-Drust.indexer=<path>`), and are skipped
when it is not built.

## Results

On an 8-core machine with 15 GB of memory, dumps in the page cache, 2026-12-12. Java 27, with `-Xmx7g -XX:+UseParallelGC`.
Wall times, end to end (starting the JVM, writing every file, checking that MAT opens the dump); median of 3 runs,
except MAT's first open (one run). The desktop was in use, with a load average of 3 to 6.

| Dump | Objects (reachable) | MAT's first open | Java `--parse` | `--parse --rust` |
|---|---|---|---|---|
| 1.8 GB, orderly | 40.2 M (40.1 M) | 97.7 s | 36.4 s | 17.9 s |
| 1.7 GB, randomly linked | 25.8 M (20.5 M) | 103.8 s | 38.9 s | 17.9 s |

Memory: the Rust indexer's own at most 3.1 GB and 1.8 GB, besides the pages of the dump it reads (which the kernel
can drop and read again), then the JVM 0.2 GB; the Java `--parse` 8.4 GB and 7.8 GB of peak RSS. The indexer reports
both for each phase.

### Larger dumps

The largest this machine can make; too large for the Java `--parse` here (about 200 bytes an object). One run each of
`--parse --rust`, MAT opening the result:

| Dump | Objects (reachable) | `--parse --rust` | The indexer's own memory, at most |
|---|---|---|---|
| 4.4 GB, orderly | 100.6 M (100.1 M) | 53.1 s (52.0 s without huge pages) | 7.0 GB |
| 4.0 GB, randomly linked | 63.0 M (51.2 M) | 52.4 s | 4.5 GB |

Memory grows with the objects, about 70 bytes each at most (the peak comes while the inbound references are built,
as both directions of every reference are held). Time grows faster than the objects: 2.4 times the objects of the
randomly linked 1.7 GB dump took 2.9 times its time, 2.5 times the objects of the orderly one 3 times. The dump (4.4
GB) and the indexer no longer fit in this machine's memory together: the dump is read from disk again, and the files
written wait for the disk. Then huge pages no longer help: the kernel has to make room for each one. One run of the
orderly dump at a moment the desktop needed memory too took 77 s.

So for a 60 GB dump of about a billion objects, expect some 70 GB of the indexer's own memory, and the time of these
runs scaled up, more if the dump does not stay in the page cache; to be measured.

In every run the 11 files compared (the 10 above and `i2sv2.index`) were the same as the Java `--parse`'s, whose files
match MAT's. Dumps compared: the repository's sample dump (JDK 8, 15 thousand objects), the two above, a dump of the
test JVM, and (bulk files only) two of 3 million objects from JDK 27, one of them with 8-byte references
(`-XX:-UseCompressedOops`).

### Where the time goes

From the reports of one end-to-end run each, of the runs above. Each program writes some files while it computes
others, so a row is the time between two reports:

| Phase | Rust, orderly | Rust, random | Java, orderly | Java, random |
|---|---|---|---|---|
| First pass: classes, roots, addresses (MAT's own in Java) | 0.8 s | 0.5 s | 6.8 s | 5.8 s |
| Second pass: objects and references | 2.2 s | 2.8 s | 2.2 s | 4.1 s |
| Reachable objects (a depth-first search, sequential) | 1.2 s | 3.0 s | 0.6 s | 5.5 s |
| Unreachable removed, renumbering, inbound references, first files | 2.7 s | 3.2 s | 5.3 s | 4.3 s |
| Dominator tree (Rust: predecessors in preorder, in parallel, then sequential) | 3.6 s | 3.2 s | 2.3 s | 8.7 s |
| Retained sizes, dominator tree sorted, dominator files | 1.1 s (files below) | 1.0 s (files below) | 6.9 s | 3.6 s |
| Retained size of each class's instances (Rust: with writing `domIn`, `domOut`, `o2ret`) | 3.8 s | 1.9 s | 6.6 s | 2.9 s |
| Master index (Java, from the model file in Rust's case) | 0.3 s | 0.2 s | 0.2 s | 0.3 s |
| Starting the JVM, reading the model, checking the files open | 2.2 s | 1.9 s | 1.6 s | 1.9 s |

Most of the gain comes from doing MAT's first pass, from writing the files in parallel, and from computing the classes'
retained sizes in one pass over the dominator tree in preorder, where MAT walks up from each object.

The two graph algorithms, the depth-first search and the dominator tree (Semi-NCA), cannot be parallel: each step
needs the one before. What limits them is waiting on memory, one random read after another, not the instructions, and
what speeds them up is having more reads in flight and shorter waits. On the randomly linked dump they went from 4.2 s
and 6.7 s to 3.0 s and 3.2 s:

- Huge pages: random reads over gigabytes of 4 KB pages also miss the TLB; with 2 MB pages far fewer do. About a
  quarter off both.
- The dominators' loop reads its predecessors in order, as preorder numbers, which a parallel pass prepares from the
  inbound references, and the four values it keeps of each node are in one 16-byte record, one cache miss rather
  than four, which it starts loading a few predecessors ahead.
- The depth-first search starts loading what the checks of the next few references of an object read. It is still
  about two waits on memory for each object it finds (its record, then its references), which a depth-first search
  cannot avoid: what it reads next depends on what it just read.

The order of the depth-first search does not matter: the dominator tree is the same for any, and so are the files
(checked with a search that visits references in the opposite order).

What a 60 GB dump shows is still open: see [Larger dumps](#larger-dumps).

## Heap report (`--report`)

`--report` (also `--parse --rust <indexer> --report` in the server) writes `dump.report.md`: what MAT's System
Overview and Leak Suspects reports tell, with duplicate strings, duplicate classes and identical objects, as one Markdown file meant for a language model as much as for a person, with
tables of numbers instead of charts and every object named by class and address, which the MCP server's tools take.
It is computed from what the indexer has in memory at the end (dominator tree, retained sizes, classes, GC roots,
stacks), with MAT's rules, so the numbers are MAT's:

- overview: sizes, counts, dump date, unreachable objects removed, the JVM, OS and command line, and all the system
  properties (`java.lang.System.props`)
- leak suspects (`find_leaks` at 10%, as the Leak Suspects report runs it): single objects with their accumulation
  point (the chain down to it, what it holds) and the shortest path from a GC root to it, with the field of each
  step; classes whose instances at the top of the dominator tree retain more than 10%, with MAT's common path to the
  instances and its accumulation point; for each, what the retained memory is made of by class
- top consumers (`top_consumers` at 1%): biggest objects, classes, class loaders, packages
- class histogram by MAT's approximate retained size
- duplicate strings: every `java.lang.String` grouped by value, as MAT's `group_by_value` groups them (strings with
  no characters in the dump together, as null), with how many strings hold a value held twice or more, what keeping
  one string of each value would free (what the others retain), and the 30 values held by 10 strings or more that
  would free the most. MAT's Component Report samples 100 strings per array class; this takes them all. Each
  string's characters are hashed where they lie in the dump, in parallel, then strings of an equal hash are grouped by
  their characters, so a collision cannot merge two values
- duplicate classes (`duplicate_classes`): class names defined by more than one class loader, with the loaders
- identical objects, only with `--identical-objects` (MAT has no such query): instances of the same class with the same value in every field, a
  reference being the same when it is to the same object, such as equal `Integer`s or `Date`s, empty collections, or
  nodes holding the same item. Their bytes in the dump are hashed with their class, in parallel (12 bytes per instance
  while they are grouped), then equal hashes are compared byte for byte. It gives what keeping one of each value would
  free, by class, and the 20 values that would free the most, with their fields. Strings, arrays, `java.lang.Class`
  instances (the primitive types' classes) and classes without instance fields (every `new Object()` is alike) are
  left out. Whether copies can be shared is the application's to judge: not objects it changes, compares by identity
  or locks on
- threads by retained size, with name, state and daemon flag, the stacks of the biggest and the locals of each frame
- threads, class loaders (their `name` field, JDK 9+) and strings are named wherever they appear

Field values are read from the dump (`src/heap.rs`), finding each object through `o2hprof.index` read back from the
file, so the positions need no memory; strings are JDK 8 `char[]` or JDK 9+ `byte[]` with a coder.

Paths from GC roots (`src/paths.rs`) are MAT's breadth-first search backwards over the inbound references, read back
from `inbound.index`, skipping a referrer that holds the object only through a field `find_leaks` excludes:
`Reference.referent`, except in a `Finalizer`, whose `unfinalized` is excluded instead (MAT's excludes are a map by
class, and the later one replaces the earlier for `Finalizer`, a `Reference`). For a class suspect, the paths of all its instances come from one breadth-first search
forward from the GC roots over `outbound.index`, as MAT's `MultiplePathsFromGCRootsComputerImpl` does it (each level
in id order, the first referrer to reach an object being its parent), so among equally short paths each instance gets
the one MAT gives it; going down the common path, objects with as many paths are taken in the order of MAT's
`HashMapIntObject`, so the common path and accumulation point are MAT's. That search visits at most the whole
reachable heap: 3–5 s on the bench dumps when the instances are the last objects reached.

It takes 1.5 s on orderly40m (5.0 M strings) and 1.1 s on random28m (1.7 M strings), of which the duplicate strings
are 0.6 and 0.4 s; `--identical-objects` adds 1.1 and 0.5 s; plus 2–3.6 s for the classes' retained sizes,
which `--model` computes anyway. It does not raise the peak memory: the duplicate strings take 16 bytes per string
and the identical objects 12 per instance while they are grouped, one after the other (2.4 GB at most on
orderly40m, whose peak is 2.9 GB). MAT's `group_by_value` on the 1.7 M strings of random28m takes 8.7 s, on one thread. A server test checks its
duplicate strings and classes against MAT's `group_by_value` and `duplicate_classes`, its identical objects against
MAT's field values of every instance, and its suspects, biggest objects, system properties and threads against MAT's snapshot of the sample dump; another builds a
class suspect in the test JVM and checks every accumulation point against MAT's `find_leaks`.

Compared with MAT 1.16's own reports (`ParseHeapDump.sh <dump> org.eclipse.mat.api:suspects
org.eclipse.mat.api:overview`, 8 GB heap), run on the same index files so that MAT does not parse again:

| Dump | MAT: both reports, including reopening the dump | `--report` |
|---|---|---|
| orderly40m (40 M objects) | 36 s | 0.9 s (1.5 s with duplicate strings, 2.6 s with identical objects too) |
| random28m (20.5 M reachable) | 34 s | 0.7 s (1.1 s with duplicate strings, 1.6 s with identical objects too) |

On orderly40m MAT's suspect is the same: the main thread retains 1,219,912,968 bytes, accumulated in a
`java.lang.Object[]`, with the same objects and sizes by class. MAT's report time grows with the dump (its queries read
the index files back object by object), so the gap on a 60 GB dump should be larger; that is still to be measured.

## MAT rules it reproduces

Those of the prototype (see `../prototype/hprof-indexer`), and:

- Object ids: the addresses sorted, MAT's system class loader pseudo object at address 0 among them.
- Object alignment and compressed references found as MAT finds them: the greatest common divisor of the address gaps,
  and an object array that starts inside the one before it in the file.
- Outbound references: the class first, then the other objects in id order, each once. A thread refers to the locals
  of its stack, and a class to java.lang.Class, its superclass, its loader and the objects of its static fields.
- GC roots as MAT reads them in file order: a stack root before its thread's record is a global root.
- MAT's own sort (`ArrayUtils`), whose order of equal keys shows in `domOut`. Its two sides of each split are sorted
  in parallel, which gives the same order.
- The `threads` file in the order of MAT's own hash map.
- The order of MAT's hash maps of classes and of GC roots, which is the order of `getClasses()`, `getGCRoots()` and
  `i2sv2.index`: the model file lists them in the order MAT's parser adds them, and the Java side replays MAT's steps
  with MAT's own map classes.
- The retained size of a class's instances as `calculateMinRetainedHeapSizeForClasses` computes it, java.lang.Class,
  which is in its own list twice, counted twice.

## Not handled (exit status 3)

Fake classes MAT would make up (an instance whose class is missing from the dump, a missing superclass or
java.lang.Class), class objects with instance records, dumps exported from other formats, several dumps in one file,
names or classes defined after the heap dump starts, a `HEAP_DUMP` record that may be longer than 4 GB, and HPROF
versions other than 1.0.1 and 1.0.2 (MAT reads only those). A gzipped dump is not handled either. A truncated dump is
an error.
