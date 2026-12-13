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

### Index a large dump from the command line

The first open of a dump builds MAT's index files, which takes about an hour for a dump of tens of GB. `--parse`
builds the same files from a shell, without an MCP client, two to three times faster:

    java -Xmx150g -jar mat-calcite-mcp-<version>.jar --parse /path/to/dump.hprof

The files go next to the dump, as when the server opens it, and every later open (by the server, or by MAT itself)
reads them at once instead of parsing. The command prints each phase with its time and memory, then a summary, and
exits with 0 on success, 1 if a dump failed and 2 for a usage error. It takes several dumps, and `--force` to replace
index files that already exist; without it, it refuses to touch them.

- **Heap:** give the JVM 100 to 150 bytes per object in the dump (`-Xmx`), more when objects have many
  references: a dump of a billion objects needs 100 to 150 GB. That is two to three times what MAT's own first open
  needs, which trades time for memory. The command says so when the heap is too small. The dump itself is mapped
  into memory, not read into the heap.
- **Same files as MAT:** the index files hold what MAT writes on its first open, byte for byte but for the order of
  the entries in its cache of class retained sizes, and the command opens them with MAT before it finishes. It builds them in a hidden work directory next to the dump and moves them
  into place only when they are complete, so a failure leaves no index files behind.
- **When it hands over to MAT:** a gzipped dump, a file with several dumps, MAT preferences that change parsing
  (strictness other than stop, `hprofAddClassRefs`, `methodsAsClasses`), an installed parsing enhancer, or a dump
  with records it does not know go to MAT's own parser, which writes the same files at MAT's speed. The command
  prints `Using MAT's own parser, because ...` when it does. A truncated dump, or one with more objects than MAT can
  index, is an error.

With Docker, run the image with the same argument:

    docker run --rm --network none --user "$(id -u):$(id -g)" -v /path/to/dumps:/dumps -e JAVA_TOOL_OPTIONS=-Xmx150g ghcr.io/miguelnieto/mat-calcite-mcp:<version> --parse /dumps/dump.hprof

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
- [`skills/mat-heap-analysis`](skills/mat-heap-analysis/SKILL.md): the same as a short Claude Code skill. Copy the
  folder to `~/.claude/skills/` (or a project's `.claude/skills/`) and the assistant loads it when you ask about a
  heap dump.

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
