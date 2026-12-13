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

    ./target/release/hprof-indexer /path/to/dump.hprof [--out PREFIX] [--model] [--threads N]

The files go next to the dump, with MAT's names, unless `--out` gives another prefix. It prints each phase with its
time and peak RSS. Exit status: 0 done, 1 error, 2 usage. Status 3 means a dump this program does not handle but MAT's
own parser may handle.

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
| 1.8 GB, orderly | 40.2 M (40.1 M) | 97.7 s | 38.1 s | 19.1 s |
| 1.7 GB, randomly linked | 25.8 M (20.5 M) | 103.8 s | 38.9 s | 24.3 s |

Memory: the Rust indexer's own at most 3.1 GB and 1.8 GB, besides the pages of the dump it reads (which the kernel
can drop and read again), then the JVM 0.2 GB; the Java `--parse` 8.4 GB and 7.8 GB of peak RSS. The indexer reports
both for each phase.

### Larger dumps

The largest this machine can make; too large for the Java `--parse` here (about 200 bytes an object). One run each of
`--parse --rust`, MAT opening the result:

| Dump | Objects (reachable) | `--parse --rust` | The indexer's own memory, at most |
|---|---|---|---|
| 4.4 GB, orderly | 100.6 M (100.1 M) | 53.4 s | 7.0 GB |
| 4.0 GB, randomly linked | 63.0 M (51.2 M) | 61.0 s | 4.5 GB |

Memory grows with the objects, about 70 bytes each at most (the peak comes while the inbound references are built,
as both directions of every reference are held). Time grows a bit faster than the objects in the randomly linked heap
(2.4 times the objects, 2.7 times the time: the depth-first search and the dominator tree wait on memory more as the
heap grows) and more in the orderly one (2.5 times, 3.5 times), where the dump (4.4 GB) and the indexer no longer fit
in this machine's memory together: the dump is read from disk again, and the files written wait for the disk.

So for a 60 GB dump of about a billion objects, expect some 70 GB of the indexer's own memory, and the time of these
runs scaled up, more if the dump does not stay in the page cache; to be measured.

In every run the 11 files compared (the 10 above and `i2sv2.index`) were the same as the Java `--parse`'s, whose files
match MAT's. Dumps compared: the repository's sample dump (JDK 8, 15 thousand objects), the two above, a dump of the
test JVM, and (bulk files only) two of 3 million objects from JDK 27, one of them with 8-byte references
(`-XX:-UseCompressedOops`).

### Where the time goes

From the reports of one end-to-end run each. Each program writes some files while it computes others, so a row is
the time between two reports:

| Phase | Rust, orderly | Rust, random | Java, orderly | Java, random |
|---|---|---|---|---|
| First pass: classes, roots, addresses (MAT's own in Java) | 1.0 s | 0.6 s | 6.8 s | 5.8 s |
| Second pass: objects and references | 2.1 s | 2.5 s | 2.2 s | 4.1 s |
| Reachable objects (a depth-first search, sequential) | 0.8 s | 4.2 s | 0.6 s | 5.5 s |
| Unreachable removed, renumbering, inbound references, first files | 2.9 s | 3.2 s | 5.3 s | 4.3 s |
| Dominator tree (sequential) | 3.1 s | 7.3 s | 2.3 s | 8.7 s |
| Retained sizes, dominator tree sorted, dominator files | 2.1 s (files below) | 1.3 s (files below) | 6.9 s | 3.6 s |
| Retained size of each class's instances (Rust: with writing `domIn`, `domOut`) | 3.5 s | 1.2 s | 6.6 s | 2.9 s |
| Writing the last files | 1.1 s | 1.0 s | | |
| Master index (Java, from the model file in Rust's case) | 0.3 s | 0.2 s | 0.2 s | 0.3 s |
| Starting the JVM, reading the model, checking the files open | 1.3 s | 1.4 s | 1.6 s | 1.9 s |

Most of the gain comes from doing MAT's first pass, from writing the files in parallel, and from computing the classes'
retained sizes in one pass over the dominator tree in preorder, where MAT walks up from each object. The two
sequential graph algorithms, the depth-first search and the dominator tree, take about the same time in both
languages, because waiting on memory limits them, not the instructions. In a randomly linked heap they take most of
the time: about 12 of the 24 s.

What a 60 GB dump shows is still open: see [Larger dumps](#larger-dumps).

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
