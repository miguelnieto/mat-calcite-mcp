# Changelog

## [0.5.0] - 2026-12-13

For machines short of memory, the Rust indexer now says up front what is missing, and `--low-memory` indexes anyway
using swap. The jar carries the Claude Code skill and the long guide of its version.

### New

- The Rust indexer checks the memory and disk before the work that needs them: once it has counted the objects, it
  stops if the memory available (a container's limit included) is short of about 80 bytes per object, or the disk of
  the index files short of about 60, and says what is missing, instead of being killed by the system partway through.
- `--parse --rust --low-memory`: when the memory is short but the system's free swap makes up the rest, index anyway,
  slower. `--no-memory-check` skips the check. The README's Memory section gives the memory to plan per GB of dump.
- The jar carries the Claude Code skill and the long guide (`docs/querying.md`) of its version, with that version
  in their commands: `--install-skill [<skills folder>]` writes the skill to `~/.claude/skills/mat-heap-analysis/`
  (or the folder given), `--skill` prints it, and `--guide` prints the guide, which the skill has the assistant
  run for the details. The skill now gives ready-to-run commands to index a large dump (`--parse --rust --report`, `--low-memory`), says to read
  `<dump>.report.md` first, and shows `--query` with a folder of `.sql` files.

### Fixed

- The heap report's duplicate strings could differ from MAT's when two strings differ only after their first 1024
  characters: MAT's `group_by_value` compares strings by its name of them, cut there (and with characters outside
  printable ASCII written `\uXXXX`), so it counts them as one value. The report now does the same.

### Security

- Dependabot alerts now cover the Java libraries of the jar too: the Build workflow sends the resolved Gradle
  dependencies to GitHub's dependency graph, which until now held only the Rust indexer's and the workflows'.
- The build runs on Gradle 8.14.4, which fixes CVE-2026-22816 and CVE-2026-22865 (Gradle could resolve a dependency
  from the next repository when one did not answer or its host was unknown); the first alerts Dependabot raised once
  it saw the Gradle build. They concern building the project, not the jar, and the build's dependency verification
  already rejected a file whose checksum differs. The wrapper now also checks the Gradle download's SHA-256.

## [0.4.0] - 2026-12-13

The jar now carries the Rust indexer for Linux, macOS and Windows, so `--parse --rust` needs nothing else installed.

### New

- The jar carries the Rust indexer for Linux (x86-64 and arm64, glibc 2.28 or later), macOS (Apple silicon and
  Intel) and Windows (x86-64): `--parse --rust` without a path runs it, copied once to a cache folder of yours. The
  environment variable `MAT_RUST_INDEXER` names another one, and the container image sets it to its own, so `--rust`
  alone works there too. `--rust <path>` still runs the build you give.

### Fixed

- The heap report's common path of a class suspect, and so its accumulation point, could differ from MAT's. It
  searched the paths of 1,000 of the instances, one at a time, backwards from each; skipped a `Finalizer`'s
  `referent`, which MAT's `find_leaks` follows (it excludes `unfinalized` there instead); and among objects holding
  as many of the instances, took the one with the lowest id. It now does as MAT does: one search forward from the GC
  roots for all the instances, MAT's excludes, and ties in the order of MAT's hash map. On MAT's test dumps and a
  dump of a running JVM, the common paths of 108 groups of 11 classes match MAT's.
- `--query --out` printed `?` for an arrow in its progress line with Java 17 on Windows.

## [0.3.0] - 2026-12-13

From the command line, without an MCP client: `--parse` indexes a dump two to three times faster than MAT's first
open, and `--query` runs SQL queries. Experimental: a Rust indexer, five to six times faster than MAT with less
memory, which also writes a heap report for an assistant to read.

### Security

- The container image is built on Java 17.0.21.1, which fixes CVE-2026-114938 ("Java4Shell", remote code execution
  through the Base64 intrinsics on x86-64 CPUs with AVX-512 VBMI); the 0.2.0 image predates the fix. The image now
  also installs Ubuntu's security updates published since its base image was built. With the jar, run Java 17.0.21.1,
  21.0.13.1, 25.0.5.1 or later.

### New

- `java -jar mat-calcite-mcp.jar --parse <dump.hprof>...` builds MAT's index files from the command line, without an
  MCP client, two to three times faster than MAT's first open (a 2.2 GB dump of 39 million objects: 35 s instead of
  100 s), for two to three times MAT's heap. The files hold what MAT writes, so the server and MAT open the dump
  from them at once. The command prints each phase with its time and memory, refuses to replace existing index files without `--force`,
  leaves no files behind when it fails, and hands gzipped dumps, multi-dump files and non-default parser preferences
  to MAT's own parser, saying so. See [Index a large dump from the command line](README.md#index-a-large-dump-from-the-command-line).
- `java -jar mat-calcite-mcp.jar --query <dump.hprof> (<query.sql> | <folder> | -e <sql>)` runs SQL queries from
  the command line, without an MCP client: one query, or every `.sql` file of a folder, to standard output as one
  Markdown document or to one Markdown or CSV file per query. See
  [Run SQL queries from the command line](README.md#run-sql-queries-from-the-command-line).
- Experimental: `--parse --rust <hprof-indexer>` (in the container image: `/opt/mat-calcite-mcp/hprof-indexer`, for
  amd64 and arm64) indexes with a separate program in Rust (`indexer-rs/`, built with
  cargo), which writes the same files as MAT five to six times faster than MAT's first open, with about 70 to 80
  bytes per object; `--report` adds `dump.report.md`, MAT's leak suspects and system overview, with duplicate strings
  and duplicate classes (and with `--identical-objects`, objects of a class with the same field values), as one
  Markdown file, in one to three seconds. See [Faster indexing with the Rust indexer](README.md#faster-indexing-with-the-rust-indexer-experimental)
  and [Memory](README.md#memory).

## [0.2.0] - 2026-11-07

The server grows from 23 to 41 tools: dominators and threads, the analyses of Eclipse MAT with named options instead
of command lines, memory inspections, and a richer leak report that can return its numbers as JSON. Read "Changed"
before upgrading.

### Changed

- **The container image no longer runs as root.** It runs as uid 1000 (gid 1000), the first user of most Linux systems,
  and `--user` still overrides it. A dumps folder that you own with uid 1000 is writable out of the box, and the index
  files MAT writes there are yours. If the folder is not writable for uid 1000, pass `--user` with your own ids, or make
  the folder writable; before, root could write to any folder.
- **`list_references` now defaults to `direction` outgoing**, as in MAT (List objects > with outgoing references),
  where 0.1.0 defaulted to incoming. Pass `direction` incoming for the referrers. `class_references` follows the same
  default, and a `direction` other than outgoing or incoming is now an error.
- `leak_suspects` text has new sections (what the retained heap is made of, what the suspect dominates, the collection
  at the accumulation point), and the paths from a GC root read root first, each step with its reference.
- `path_to_gc_roots` takes `references`, the choices of MAT's Path To GC Roots menu (all, exclude_weak, exclude_soft,
  exclude_phantom, exclude_weak_soft, exclude_phantom_soft, exclude_phantom_weak, exclude_all). The default is MAT's
  own, and the tool now says when only references that are left out reach an object.
- The Docker examples run with `--network none`, as a JSON client configuration does too.

### New

- Memory inspections: `memory_inspections` ranks what wastes memory (duplicate strings, empty and under-filled
  collections, zero-length, sparse and constant arrays, fields that are null in most objects) and what may leak (stale
  thread-local values, classes defined by several class loaders), each with the tool that lists the examples.
  `thread_locals`, `array_waste` and `null_fields` are the new details. Estimates are upper bounds in bytes and can
  overlap.
- `dominator_tree`: MAT's dominator tree for the whole heap, as objects or summed by class, class loader or package
  (`group_by`), or what one object dominates (`address`).
- `threads`: the threads of the dumped JVM with state and retained heap, optionally with stack frames and the heap
  their locals hold, or the details of given threads.
- `leak_suspects` goes beyond MAT's Leak Suspects report and can return its numbers as data: `format` json gives one
  JSON document of raw numbers (bytes, counts, percentages, addresses) that the text is rendered from.
- Tools with explicit options for MAT analyses that were only reachable through `mat_query`:
  `merge_paths_to_gc_roots`, `gc_roots`, `class_references`, `big_drops`, `unreachable_objects`,
  `reference_statistics`, `collection_stats`, `group_by_value`, `find_strings`, `duplicate_classes`,
  `system_properties` and `oql`. The values that go into a MAT command line are validated, so a space, a quote or a
  leading dash cannot add an option such as a file to write.
- `histogram` takes `group_by` (class, package, superclass, class_loader); `retained_set` takes `excluded_references`
  (MAT's customized retained set, without opening its file option to `mat_query`).
- SQL: table function `getDominatedObjects(x)`, and `isGcRoot(x)` and `getGcRootTypes(x)`.
- `mat_query` now shows MAT's report results as text instead of a placeholder: `thread_details`, `leakhunter`,
  `finalizer_overview` and the weak, soft, phantom and finalizer reference statistics. Charts are left out, HTML is
  turned into text, and text results are cut at `max_rows` lines.
- Documentation for assistants: `docs/querying.md` (SQL dialect, table functions, recipes, what doesn't work, the
  MAT commands that work through `mat_query`) and a `mat-heap-analysis` Claude Code skill in `skills/`.

### Fixed

- `wasteful_collections` counted the slots of an empty collection twice, once in what it retains and once as unused
  slots, so an empty `new ArrayList<>(100)` showed 840 bytes of waste instead of 440. The "unused slots" column now
  covers only the collections that are not empty, and the single-collection list says how many slots an empty one has
  allocated.

### Container and security

- The README has a "Run it locked down" section: no network, a read-only filesystem, no capabilities and resource
  limits, tested together with the tools. The server needs no network.
- The release workflow smoke-tests the published image locked down and requires a non-root default user, so a change
  that makes the server need the network, a writable filesystem or root fails the release.

## [0.1.0] - 2026-11-07

First release.

- An MCP server for Java heap dumps that runs from one jar (`java -jar`) or a container image, with no Eclipse
  Memory Analyzer installation. MAT 1.17.0's heap-dump engine runs unchanged inside a minimal Equinox.
- 23 tools:
  - SQL over the heap with Apache Calcite 1.42 (`sql_query`, `explain_sql`, `export_query` to CSV);
  - MAT's per-object actions (`object_info`, `list_references`, `retained_set`, `path_to_gc_roots`,
    `immediate_dominators`), plus `mat_query` for any other MAT command;
  - analyses (`heap_overview`, `histogram`, `leak_suspects`, `compare_dumps`, `collection_contents`,
    `duplicate_strings`, `wasteful_collections`).
- Runs on Java 17 and newer: MAT 1.17.0's api bundle, the only one built for Java 21, is compiled for Java 17
  from its released source.
- Security: no file writes besides MAT's index files and CSV exports inside the export directory; `mat_query`
  refuses MAT commands that read or write files; long calls stop on timeout or `cancel_query`.
- Bundled libraries are at versions without known vulnerabilities (Avatica 1.29.0, httpclient5 5.6.5,
  jackson-core 2.22.4, Guava 33.8.0, commons-lang3 3.21.0, json-smart 2.6.1), and every downloaded artifact
  is checksum-verified.
- Derived from the MCP server of [mat-calcite-plugin](https://github.com/vlsi/mat-calcite-plugin).
