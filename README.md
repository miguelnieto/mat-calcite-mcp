# mat-calcite-mcp

A [Model Context Protocol](https://modelcontextprotocol.io) server that lets an AI assistant investigate Java heap
dumps (`.hprof`): query them with SQL ([Apache Calcite](https://calcite.apache.org)), use the per-object actions of
[Eclipse Memory Analyzer](https://eclipse.dev/mat/) (MAT), and run leak and waste analyses that return data the
assistant can reason about.

It runs headless from one jar, `java -jar mat-calcite-mcp.jar`, with no MAT installation and no GUI. Inside, MAT's
heap-dump engine runs unchanged in a minimal OSGi framework (Equinox).

It's derived from the MCP server of [mat-calcite-plugin](https://github.com/vlsi/mat-calcite-plugin), which runs
inside a MAT installation instead. See [Acknowledgements](#acknowledgements).

## Requirements

Java 17 or newer, or Docker. Nothing else.

## Install

Either:
- **Jar:** download `mat-calcite-mcp-<version>.jar` from the
  [releases](https://github.com/miguelnieto/mat-calcite-mcp/releases). Each release also has the jar's SHA-256.
- **Container image:** `docker pull ghcr.io/miguelnieto/mat-calcite-mcp:<version>` (amd64 and arm64; `latest` is
  the newest release).

## Use it

Register the server with your MCP client. For Claude Code, with the jar:

    claude mcp add mat-sql -- java -Xmx4g -jar /path/to/mat-calcite-mcp-<version>.jar

or with Docker:

    claude mcp add mat-sql -- docker run -i --rm --network none --user "$(id -u):$(id -g)" -v /path/to/dumps:/dumps ghcr.io/miguelnieto/mat-calcite-mcp:<version>

The server speaks MCP on stdin/stdout, so Docker runs it with `-i` and no TTY.

Clients that read a JSON file (a `.mcp.json`, Claude Desktop's `claude_desktop_config.json`) take the same command as
a list. A JSON file has no shell, so write your user and group ids in place of `$(id -u):$(id -g)`, for example `1000:1000`:

    {
      "mcpServers": {
        "mat-sql": {
          "command": "docker",
          "args": ["run", "-i", "--rm", "--network", "none", "--user", "1000:1000",
                   "-v", "/path/to/dumps:/dumps", "ghcr.io/miguelnieto/mat-calcite-mcp:<version>"]
        }
      }
    }

- **Heap:** MAT needs about as much heap as the dump's size. With the jar, set `-Xmx`. With Docker, the heap is
  75% of the container's memory limit (`--memory 8g`), or set `-e JAVA_TOOL_OPTIONS=-Xmx4g`.
- **Dumps in Docker:** the assistant opens them as `/dumps/<file>.hprof`. The folder must be writable for the user the
  container runs as, since MAT writes its index files there. That user is not root: it is uid 1000 by default, which is
  you on most Linux systems, and `--user "$(id -u):$(id -g)"` runs it as you on any system, so the files are yours. If
  the folder is not writable for it, opening a dump fails with `AccessDeniedException ... .lock.index`.
- **No network:** the server needs none, so `--network none` costs nothing; see [Run it locked down](#run-it-locked-down).

Then, for Claude Code, install the skill that tells the assistant which tool answers which question (see
[Guides for the assistant](#guides-for-the-assistant)):

    java -jar mat-calcite-mcp-<version>.jar --install-skill

### Commands

Without arguments the jar runs the MCP server. With one of these it runs that command instead, and exits:

| Command | What it does | Details |
|---|---|---|
| `--parse <dump>...` | Build a dump's index files from a shell (`--rust` for the faster Rust indexer, `--report` for a heap report) | [Index a large dump](#index-a-large-dump-from-the-command-line) |
| `--query <dump> (-e <sql> \| <file.sql> \| <folder>)` | Run SQL against a dump without the MCP server | [Run SQL queries](#run-sql-queries-from-the-command-line) |
| `--install-skill [<skills folder>]` | Install the Claude Code skill of this version (`~/.claude/skills` by default) | [Guides](#guides-for-the-assistant) |
| `--skill` | Print the skill | [Guides](#guides-for-the-assistant) |
| `--guide` | Print the long guide: the SQL dialect, the functions, recipes, every tool | [Guides](#guides-for-the-assistant) |

Each takes `--help`. With Docker, give the command after the image name.

### Index a large dump from the command line

The first open of a dump builds MAT's index files, which takes about an hour for a dump of tens of GB. `--parse`
builds the same files from a shell, without an MCP client, two to three times faster:

    java -Xmx150g -jar mat-calcite-mcp-<version>.jar --parse /path/to/dump.hprof

The files go next to the dump, as when the server opens it, and every later open (by the server, or by MAT itself)
reads them at once instead of parsing. The command prints each phase with its time and memory, then a summary, and
exits with 0 on success, 1 if a dump failed and 2 for a usage error. It takes several dumps, and `--force` to replace
index files that already exist; without it, it refuses to touch them.

All its options:

| Option | What it does |
|---|---|
| `--force` | Replace index files that already exist |
| `--rust [<hprof-indexer>]` | Index with the Rust indexer (experimental, faster, less memory): the one the jar carries, the one `MAT_RUST_INDEXER` names, or the path given. See [below](#faster-indexing-with-the-rust-indexer-experimental) |
| `--report` | With `--rust`: also write `<dump>.report.md`, a heap report for an assistant to read |
| `--identical-objects` | With `--report`: also find the instances of a class with the same field values |
| `--low-memory` | With `--rust`: index even when the memory is short, if the system's swap makes up the rest; slower. See [Memory](#memory) |
| `--no-memory-check` | With `--rust`: skip the check of memory and swap made before indexing |
| `-DMAT_HPROF_DUMP_NR=#1` | Before `-jar`: which dump of a file of several dumps to index |
| `--help` | Print the usage |

- **Heap:** give the JVM 100 to 150 bytes per object in the dump (`-Xmx`), more when objects have many
  references: a dump of a billion objects needs 100 to 150 GB. That is two to three times what MAT's own first open
  needs, which trades time for memory. The command says so when the heap is too small. The dump itself is mapped
  into memory, not read into the heap.
- **Same files as MAT:** the index files hold what MAT writes on its first open, byte for byte but for the order of
  the entries in its cache of class retained sizes, and the command opens them with MAT before it finishes. It builds them in a hidden work directory next to the dump and moves them
  into place only when they are complete, so a failure leaves no index files behind.
- **When it hands over to MAT:** a gzipped dump, MAT preferences that change parsing (strictness other than stop,
  `hprofAddClassRefs`, `methodsAsClasses`), an installed parsing enhancer, or a dump with records it does not know go
  to MAT's own parser, which writes the same files at MAT's speed. The command prints `Using MAT's own parser,
  because ...` when it does. A truncated dump, or one with more objects than MAT can index, is an error.
- **A file of several dumps** (the old hprof agent writes them): MAT indexes one of them, so say which with
  `-DMAT_HPROF_DUMP_NR=#1` (or `#2`, ...) before `-jar`, and MAT's parser indexes it. Without it the command stops and
  says so.

With Docker, run the image with the same argument:

    docker run --rm --network none --user "$(id -u):$(id -g)" -v /path/to/dumps:/dumps -e JAVA_TOOL_OPTIONS=-Xmx150g ghcr.io/miguelnieto/mat-calcite-mcp:<version> --parse /dumps/dump.hprof

### Faster indexing with the Rust indexer (experimental)

`indexer-rs/` holds a second indexer, written in Rust: a separate program that reads the dump and writes the same
index files as MAT, byte for byte, while the Java side writes only MAT's small master index and checks that MAT
opens the result. `--parse --rust` uses it, and `--report` adds a heap report:

    java -jar mat-calcite-mcp-<version>.jar --parse --rust --report /path/to/dump.hprof

What it gains, on dumps made for the purpose, on an 8-core machine with 15 GB of memory (wall times, end to end):

| Dump | MAT's first open | `--parse` | `--parse --rust` | MAT's Leak Suspects and System Overview | `--report` |
|---|---|---|---|---|---|
| 1.8 GB, 40 M objects, orderly links | 98 s | 36 s | 18 s | 36 s | 0.9 s |
| 1.7 GB, 26 M objects, random links | 104 s | 39 s | 18 s | 34 s | 0.7 s |
| 4.4 GB, 101 M objects, orderly links | | too large for this machine | 53 s | | |
| 4.0 GB, 63 M objects, random links | | too large for this machine | 52 s | | |

- **Time:** five to six times faster than MAT's first open, twice as fast as the Java `--parse`. It does all of the
  parse itself (the Java `--parse` still uses MAT's first pass), on all cores, with flat arrays laid out for the
  depth-first search and dominator tree, which are the slow part on a large heap.
- **Memory:** about 70 to 80 bytes per object, against 100 to 150 of heap for the Java `--parse` (and more of the
  process's memory): 3.1 GB rather than 8.4 GB on the 40 M object dump, 7.0 GB on the 101 M one. It holds flat arrays
  rather than Java objects, and frees each one as soon as it is done with. See [Memory](#memory).
- **The heap report** (`--report`): `dump.report.md` next to `dump.hprof`, what MAT's Leak Suspects and System Overview reports tell, as
  one Markdown file written for an assistant to read: leak suspects with their accumulation points and paths from GC
  roots, top consumers, the class histogram, duplicate strings, duplicate classes, threads with their stacks,
  system properties; with `--identical-objects`, also the instances of a class with the same field values. Computed with MAT's rules from what the indexer has in memory at the end, so its numbers are
  MAT's, in one to three seconds rather than half a minute for MAT's reports. Duplicate strings group every string, in
  parallel, where MAT's `group_by_value` takes 8.7 s for 1.7 M strings on one thread.
- **Same files as MAT:** the tests compare every index file with MAT's, byte for byte, on the sample dump, a dump of
  the test JVM and the ten HPROF dumps of MAT's own tests (JDK 5 to 9, 32 and 64 bit), then every object of the two
  snapshots.
- **When it does not apply:** a gzipped dump, a file of several dumps (with `-DMAT_HPROF_DUMP_NR`), and HPROF records
  it does not know go to the Java parser or to MAT's, which the command says; it writes no report then.
- **Where it comes from:** the jar carries it for Linux (x86-64 and arm64, glibc 2.28 or later: RHEL 8, Debian 10,
  Ubuntu 18.10 and later), macOS (Apple silicon and Intel) and Windows (x86-64), each built, tested and run on its
  own system for the release. A program cannot run from inside a jar, so `--rust` copies the one for your system
  once to a cache folder (`~/.cache/mat-calcite-mcp`, or `$XDG_CACHE_HOME`; `~/Library/Caches/mat-calcite-mcp` on
  macOS; `%LOCALAPPDATA%\mat-calcite-mcp` on Windows), under a name made of its SHA-256, and runs it from there.
  `--rust <path>` runs another build instead, such as one of your own (`cargo build --release` in `indexer-rs/`), and
  so does `--rust` when the environment variable `MAT_RUST_INDEXER` names one. The Docker image sets it to its own
  copy.

With Docker:

    docker run --rm --network none --user "$(id -u):$(id -g)" -v /path/to/dumps:/dumps -e JAVA_TOOL_OPTIONS=-Xmx4g ghcr.io/miguelnieto/mat-calcite-mcp:<version> --parse --rust --report /dumps/dump.hprof

`--memory`, if you give it, must leave room for the Rust indexer as well as the JVM: see [Memory](#memory).

Measurements, design and the MAT rules it reproduces: [indexer-rs/README.md](indexer-rs/README.md).

### Memory

Indexing a dump and querying it are separate steps, in separate processes: what one takes is free again before the
next starts. Size the machine for the larger of the two.

**Rule of thumb, by the dump's size on disk** (from the measured one object per 40 to 65 bytes of dump, below):

| Step | Memory per GB of dump | For a 10 GB dump | For a 60 GB dump |
|---|---|---|---|
| `--parse --rust` | 1.1 to 2 GB, for the Rust program; then `-Xmx4g` for the JVM | 11 to 20 GB | 65 to 120 GB |
| `--parse` (Java only) | 1.5 to 3.75 GB of heap (`-Xmx`) | 15 to 38 GB | 90 to 225 GB |
| the server's first open, without index files (MAT's parse) | about 1 GB of heap | about 10 GB | about 60 GB |
| querying an indexed dump: the server, `--query` | less than indexing; depends on the queries (`-Xmx4g` to start, more for queries over many objects) | | |

Take the high end for dumps of many small objects, or of objects with many references. Memory beyond that, up to the
dump's size again, makes indexing faster (see *The dump itself* below). These come from dumps of up to 2 GB; the
60 GB column is still to be confirmed on a real dump.

The same, per object:

| Step | Who needs the memory | How much |
|---|---|---|
| `--parse` | the JVM's heap (`-Xmx`) | 100 to 150 bytes per object |
| `--parse --rust` | the Rust program, outside the JVM | about 70 to 80 bytes per object |
| | then the JVM, once the Rust program has ended | little: 0.2 GB on 40 M objects; `-Xmx4g` leaves room |
| the server's first open, without index files | the JVM's heap: MAT's own parse | about the dump's size |
| opening an indexed dump: the server, `--query`, MAT | the JVM's heap | much less than indexing it: MAT reads the index files as it needs them |

- **Objects in a dump:** about one per 40 to 65 bytes of dump in the dumps measured here, so a 60 GB dump holds
  roughly 0.9 to 1.5 billion objects: about 65 to 120 GB for the Rust indexer, 90 to 225 GB of heap for the Java
  `--parse`. Objects with many references need more. Still to be measured on such a dump.
- **The dump itself** is mapped, not read into memory: the operating system keeps the parts read in its page cache,
  and drops them under pressure. Free memory beyond what the indexer needs makes it faster, because the dump is read
  more than once; a machine with room for the dump as well indexes it at full speed.
- **The Rust indexer's memory is all returned when it ends**, before the Java side writes the master index, and before
  any query: `--query` and the server open the index files and never run it. A large `-Xmx` does no harm with `--rust`:
  the JVM takes memory only as it needs it.
- **Too little memory:** the Java `--parse` says the heap is too small. The Rust indexer checks first: once it has
  counted the objects (seconds on a large dump), before the work that needs the memory, it compares about 80 bytes
  per object with the memory available (a container's limit included). If that is short, it stops and says how much
  is missing, and whether the system's swap would make up the rest; no index file is written.
- **`--low-memory` (with `--rust`): pay in time instead.** The Rust indexer then goes on when the memory is short, as
  long as the free swap makes up the rest, and the system pages its arrays out and back in as it needs to. Slower, the
  more so the more comes from swap and the slower the disk: on the 1.7 GB randomly linked dump, held to 1 GB of
  memory (it needs 1.8 GB), 29 s instead of 19 s, with swap mostly in compressed memory (zram); expect more from a
  swap file on a disk. The index files are the same. Without enough swap it says how much to add (a swap file needs
  root: `fallocate -l 64G /swapfile && chmod 600 /swapfile && mkswap /swapfile && swapon /swapfile`, or as your
  system does it). `--no-memory-check` skips the check altogether.
- **Docker:** `--memory` covers everything in the container, the JVM and the Rust program together. With
  `--low-memory`, give the container swap too, if the host has some: `--memory 8g --memory-swap 40g` lets it use 32 GB
  of swap. `--pids-limit` counts threads as well, and the Rust indexer starts one per core.

### Run SQL queries from the command line

`--query` runs SQL queries (the dialect of `sql_query`) against a dump without the MCP server: one query, given with
`-e` or in a `.sql` file, or every `.sql` file of a folder, in name order. The results go to standard output as one
Markdown document, a section per query, or with `--out` to one file per query, Markdown or CSV:

    java -jar mat-calcite-mcp-<version>.jar --query /path/to/dump.hprof -e "select count(*) from java.lang.String"
    java -jar mat-calcite-mcp-<version>.jar --query /path/to/dump.hprof queries/
    java -jar mat-calcite-mcp-<version>.jar --query /path/to/dump.hprof queries/ --out results/ --format csv

A failing query is reported and the others still run (the exit code is then 1). Markdown shows the first 1000 rows of
each query (`--max-rows` changes it); CSV has them all. A dump without index files is indexed by MAT first, which is
slow on a large dump, so index it once with `--parse`. `--query --help` lists the options.

### Run it locked down

A heap dump can hold passwords, tokens and personal data, and the server needs nothing from the outside world: it
speaks MCP on stdin and stdout. Docker's default network lets a container reach the Internet; `--network none`
takes that away, so that nothing the server reads can be sent anywhere by the server. Everything below works
together, and the tools (SQL, the overview, leak suspects, CSV export) run unchanged:

    docker run -i --rm \
      --network none \
      --read-only --tmpfs /tmp:rw,noexec,nosuid,size=256m \
      --cap-drop ALL --security-opt no-new-privileges \
      --pids-limit 256 --memory 8g \
      --user "$(id -u):$(id -g)" \
      -v /path/to/dumps:/dumps \
      ghcr.io/miguelnieto/mat-calcite-mcp:<version>

| Flag | What it does |
|---|---|
| `--network none` | the container has no network interface except loopback: no Internet, no local network |
| `--read-only --tmpfs /tmp` | the container's filesystem cannot be written; MAT's workspace lives in memory in `/tmp`. Without the tmpfs the container does not start |
| `--cap-drop ALL`, `--security-opt no-new-privileges` | no Linux capabilities, and no way to gain privileges |
| `--pids-limit`, `--memory` | bound the processes and the memory (the JVM heap is 75% of `--memory`) |
| `--user` | runs as your user, so the files written next to your dumps are yours. The default is uid 1000, never root |

The only place the container writes besides `/tmp` is the dumps folder: MAT's index files and CSV exports. That folder
can be mounted read-only (`-v /path/to/dumps:/dumps:ro`) once a dump has been opened once with a writable mount, so
that its index files exist. On a dump with no index files yet, a read-only mount fails with
`Read-only file system`.

### Tools

| Area | Tools |
|---|---|
| Dumps and schema | `open_heap_dump`, `list_heap_dumps`, `close_heap_dump`, `list_tables`, `describe_table` |
| SQL | `sql_query` (markdown, row limit), `explain_sql`, `sql_reference`, `export_query` (CSV, all rows) |
| One object, as on MAT's context menu | `object_info`, `list_references`, `retained_set` (optionally ignoring references), `path_to_gc_roots` (optionally through weak references), `immediate_dominators`, `collection_contents` |
| Why memory is held | `dominator_tree` (whole heap, or one object), `merge_paths_to_gc_roots` (many objects), `gc_roots`, `class_references`, `big_drops`, `threads` |
| Waste and leaks | `heap_overview`, `histogram` (by class, package, superclass or class loader), `leak_suspects` (text, or JSON with the raw numbers), `compare_dumps`, `duplicate_strings`, `wasteful_collections`, `collection_stats`, `group_by_value`, `reference_statistics`, `unreachable_objects`, `duplicate_classes`, `memory_inspections` (ranked waste), `array_waste`, `null_fields`, `thread_locals` |
| Search and context | `find_strings`, `system_properties`, `oql` |
| Any other MAT command | `mat_query`, e.g. `top_consumers`, `find_leaks`, `thread_stack` |
| Control | `cancel_query`; every long call also takes `timeout_seconds` |

Results show objects as `class @ 0xaddress`, and the object tools take those addresses, so the assistant can chain
calls: find the biggest maps with `sql_query`, then ask `path_to_gc_roots` why one is alive.

### Guides for the assistant

- [`docs/querying.md`](docs/querying.md): the SQL dialect, the table functions, the Calcite features that work
  (`QUALIFY`, `ASOF JOIN`, window frames, bitwise operators) and those that don't, and investigation recipes. Every
  query in it was run against a real dump.
- [`skills/mat-heap-analysis`](skills/mat-heap-analysis/SKILL.md): a short Claude Code skill, which says which tool
  answers which question and gives the commands to index a large dump and to run SQL from a shell; for the details
  it has the assistant run `--guide`.

The jar carries both of its own version, with that version in their commands. `--install-skill` installs the skill
where Claude Code loads it when you ask about a heap dump, `--skill` prints it, and `--guide` prints the long guide:

    java -jar mat-calcite-mcp-<version>.jar --install-skill                 # to ~/.claude/skills
    java -jar mat-calcite-mcp-<version>.jar --install-skill .claude/skills  # for one project
    java -jar mat-calcite-mcp-<version>.jar --guide
    docker run --rm ghcr.io/miguelnieto/mat-calcite-mcp:<version> --skill > ~/.claude/skills/mat-heap-analysis/SKILL.md

Installing again replaces it, so do so after an upgrade. With Docker, create the folder first
(`mkdir -p ~/.claude/skills/mat-heap-analysis`).

### Files it writes

- **MAT's index files:** opening a dump writes them next to it, so a dump's directory must be writable. The first
  open of a large dump builds them, which takes a while; later opens reuse them. `--parse` builds them ahead of time
  (see [above](#index-a-large-dump-from-the-command-line)).
- **Preferences and logs:** in `~/.mat-calcite-mcp/workspace`, or the directory given with
  `-Dosgi.instance.area=<dir>`.
- **CSV exports:** `export_query` writes only `.csv` files, and only inside the export directory. That is the dump's
  directory, unless the environment variable `MAT_MCP_EXPORT_DIR` names another one.

### Security

The assistant reads heap contents. A heap can hold text written by outsiders, such as request bodies, messages or
log lines, possibly written to steer an assistant. So:

- **Network:** the server needs no network. With Docker and `--network none` it cannot reach one, so it cannot
  send heap contents anywhere.
- **File writes:** the server writes files only as described above. Text cells that a spreadsheet would run as a
  formula get a leading `'`.
- **MAT commands:** `mat_query` refuses commands that read or write files, open other dumps or run reports.
  `compare_dumps` compares dumps that are already open.
- **Runaway work:** long calls stop at their timeout or on `cancel_query`. That includes SQL scans of large
  classes, which check for cancellation while they run.

## Build

    ./gradlew check :server:export

This writes `server/build/distributions/executable/mat-calcite-mcp.jar` and runs the tests inside Equinox with MAT.
Any JDK 17 or newer builds it; the bytecode is Java 17.

The Rust indexer (`indexer-rs/`, experimental) is a separate build, with a Rust toolchain (`cargo`):

    cargo build --release --manifest-path indexer-rs/Cargo.toml
    cargo test --release --manifest-path indexer-rs/Cargo.toml

This writes `indexer-rs/target/release/hprof-indexer`, which the jar then carries for this machine's system (the
release builds it on each system and passes the five to Gradle with `-Pindexers=<folder>`, as
`<folder>/<system>-<cpu>/hprof-indexer`). Build it before `./gradlew check` and the
tests run the `--rust` path too: they compare its index files with MAT's, byte for byte, and its heap report with
MAT's queries. Without it those tests are skipped; `-Drust.indexer=<path>` points them to another build. With a
checkout of Eclipse MAT next to this one (`../mat`), or `-Dmat.test.dumps=<folder>`, they also run both parsers on
the HPROF dumps of MAT's own tests.

The Docker image builds the indexer itself, for amd64 and arm64, from `indexer-rs/`; build the jar first:

    ./gradlew :server:export && docker build -t mat-calcite-mcp .

### How it's put together

- **MAT and the Eclipse runtime** aren't on Maven Central. Gradle reads their p2 update sites as Ivy repositories:
  a site's `plugins/` folder holds plain `<bundle>_<version>.jar` files (see `build.gradle.kts`). Pinned in
  `gradle/mat-platform.gradle.kts` and `gradle/eclipse-platform.gradle.kts`:
  - MAT 1.17.0's parser, hprof and report bundles.
  - The Eclipse 4.40 runtime bundles MAT 1.17.0 ships with, at the same versions.
  - Felix SCR, which runs the Eclipse runtime's Declarative Services components.
- **MAT's api bundle is rebuilt for Java 17** (`mat-api-java17/`). MAT 1.17.0 compiled that one bundle for Java 21;
  its only Java 21 trace is a bridge method the compiler adds for `List.reversed()`. The build:
  1. downloads MAT's source at the commit 1.17.0 was built from, and checks a digest of the files;
  2. compiles it with `--release 17`;
  3. packs the classes into the released jar's other content, under the version `1.17.0.202606011933-java17`
     and a manifest that asks for Java 17.

  Apart from compiler conventions and that bridge method, the rebuilt classes have the same fields and methods
  as the released ones. The rebuilt jar isn't signed.
- **Calcite and the libraries it uses** are embedded in the server bundle (`Bundle-ClassPath`), not wrapped one by
  one: see `server/build.gradle.kts`.
- **[bnd](https://bnd.bndtools.org)** builds the bundles, resolves `server/mat-calcite-mcp.bndrun` and exports the
  runnable jar.
- **Every downloaded artifact is checksum-verified** (`gradle/verification-metadata.xml`). The checksums of the
  MAT and Eclipse jars match the SHA-256 their p2 sites publish; MAT's api sources are checked by their own digest.

To change a dependency, update its version, then regenerate the checksums with
`./gradlew --write-verification-metadata sha256 check :server:export`. Review the new entries before committing.

## Acknowledgements

Much of the work, and the idea, come from [mat-calcite-plugin](https://github.com/vlsi/mat-calcite-plugin) by
Vladimir Sitnikov: the Calcite schema that turns a heap dump into SQL tables, the heap functions and the table
functions are its. That project is an Eclipse Memory Analyzer plugin with a user interface (a SQL editor, a schema
browser, content assist), and it is the one to use when you want to explore a dump by hand inside MAT.

This project keeps only the headless part, as a standalone server for AI assistants, with no UI and no MAT
installation. That keeps it small and simple to run, and it may suit unattended runs such as a CI pipeline better,
where there is no desktop to open MAT on.

## License

Apache License 2.0; see `LICENSE`. The runnable jar bundles third-party software under its own licenses (EPL-2.0
for MAT and Eclipse, among others); see `NOTICE`.
