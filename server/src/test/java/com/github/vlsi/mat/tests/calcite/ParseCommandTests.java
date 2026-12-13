package com.github.vlsi.mat.tests.calcite;

import io.github.miguelnieto.matcalcitemcp.parse.ParseCommand;

import org.eclipse.mat.SnapshotException;
import org.eclipse.mat.query.IResult;
import org.eclipse.mat.query.IResultTable;
import org.eclipse.mat.query.ContextProvider;
import org.eclipse.mat.query.IContextObject;
import org.eclipse.mat.query.IContextObjectSet;
import org.eclipse.mat.snapshot.query.SnapshotQuery;
import org.eclipse.mat.snapshot.ISnapshot;
import org.eclipse.mat.snapshot.SnapshotFactory;
import org.eclipse.mat.snapshot.UnreachableObjectsHistogram;
import org.eclipse.mat.snapshot.model.GCRootInfo;
import org.eclipse.mat.snapshot.model.IClass;
import org.eclipse.mat.snapshot.model.IObject;
import org.eclipse.mat.snapshot.model.IObjectArray;
import org.eclipse.mat.snapshot.model.IStackFrame;
import org.eclipse.mat.snapshot.model.IThreadStack;
import org.eclipse.mat.util.VoidProgressListener;
import org.junit.After;
import org.junit.Assert;
import org.junit.Assume;
import org.junit.Before;
import org.junit.Test;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.OutputStream;
import java.io.PrintStream;
import java.lang.management.ManagementFactory;
import java.lang.ref.SoftReference;
import java.lang.ref.WeakReference;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;
import java.util.concurrent.CountDownLatch;
import java.util.stream.Stream;
import java.util.zip.GZIPOutputStream;
import javax.management.ObjectName;

/**
 * The {@code --parse} command: the index files it writes must be the ones MAT writes, and MAT must open the dump from
 * them without parsing it again.
 */
public class ParseCommandTests {
  /** The index files besides the master index, which holds file paths, and the class retained size cache. */
  private static final String[] SAME_BYTES = {"idx.index", "o2c.index", "a2s.index", "o2hprof.index",
      "outbound.index", "inbound.index", "domIn.index", "domOut.index", "o2ret.index", "threads",
      "i2sv2.index"};

  private Path directory;

  @Before
  public void createDirectory() throws IOException {
    directory = Files.createTempDirectory("parse-command");
  }

  @After
  public void deleteDirectory() throws IOException {
    try (Stream<Path> files = Files.walk(directory)) {
      for (Path p : (Iterable<Path>) files.sorted(Comparator.reverseOrder())::iterator) {
        Files.deleteIfExists(p);
      }
    }
  }

  private static File sampleDump() {
    return new File(System.getProperty("test.dumps", "dumps"), "mvn1m_jdk18.hprof");
  }

  /** Copies the dump into a directory of its own (index files go next to the dump). */
  private File copy(File dump, String name) throws IOException {
    Path dir = Files.createDirectories(directory.resolve(name));
    Path copy = dir.resolve(dump.getName());
    Files.copy(dump.toPath(), copy);
    return copy.toFile();
  }

  /** The prefix of MAT's index files: the path without the extension, and a dot. */
  private static String prefix(File dump) {
    String path = dump.getAbsolutePath();
    return path.substring(0, path.lastIndexOf('.') + 1);
  }

  private static final class Run {
    int exit;
    String out;
    String err;
  }

  private static Run parse(String... args) {
    ByteArrayOutputStream out = new ByteArrayOutputStream();
    ByteArrayOutputStream err = new ByteArrayOutputStream();
    List<String> all = new ArrayList<>();
    all.add("--parse");
    all.addAll(Arrays.asList(args));
    Run run = new Run();
    run.exit = ParseCommand.run(all.toArray(new String[0]), new PrintStream(out, true), new PrintStream(err, true));
    run.out = out.toString(StandardCharsets.UTF_8);
    run.err = err.toString(StandardCharsets.UTF_8);
    System.out.println(run.out);
    System.out.println(run.err);
    return run;
  }

  /** Files of the directory and their modification times. */
  private static Map<String, Long> files(File dir) {
    Map<String, Long> result = new TreeMap<>();
    File[] files = dir.listFiles();
    if (files != null) {
      for (File f : files) {
        result.put(f.getName(), f.lastModified());
      }
    }
    return result;
  }

  @Test
  public void sampleDumpGetsTheIndexesMatBuilds() throws Exception {
    compareWithMat(sampleDump());
  }

  /**
   * The Rust indexer of {@code indexer-rs}, from the system property {@code rust.indexer}; the tests that use it are
   * skipped when it is not built ({@code cargo build --release} in {@code indexer-rs}).
   */
  private static String rustIndexer() {
    String path = System.getProperty("rust.indexer", "");
    Assume.assumeTrue("the Rust indexer is not built: " + path, !path.isEmpty() && new File(path).canExecute());
    return path;
  }

  @Test
  public void sampleDumpGetsTheIndexesMatBuildsWithTheRustIndexer() throws Exception {
    compareWithMat(sampleDump(), "--rust", rustIndexer());
  }

  /** With --low-memory, when the memory is enough, the Rust indexer writes the same files. */
  @Test
  public void sampleDumpGetsTheIndexesMatBuildsWithTheRustIndexerInLowMemory() throws Exception {
    compareWithMatIn("low-memory/", sampleDump(), "--rust", rustIndexer(), "--low-memory");
  }

  /** Runs the Rust indexer itself, with the memory and swap a test makes it see; returns its exit status and output. */
  private static Run indexer(File dump, String memory, String swap, String... options) throws Exception {
    List<String> command = new ArrayList<>(List.of(rustIndexer(), dump.getPath()));
    command.addAll(List.of(options));
    ProcessBuilder pb = new ProcessBuilder(command).redirectErrorStream(true);
    pb.environment().put("HPROF_INDEXER_TEST_MEMORY", memory);
    pb.environment().put("HPROF_INDEXER_TEST_SWAP", swap);
    Process process = pb.start();
    Run run = new Run();
    run.out = new String(process.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
    run.err = "";
    run.exit = process.waitFor();
    System.out.println(run.out);
    return run;
  }

  /**
   * When the memory is short, the Rust indexer stops once it has counted the objects, with exit status 4 and what to
   * do, and writes no index file; --low-memory lets it go on when the swap makes up the rest, --no-memory-check
   * whatever the memory. --low-memory and --no-memory-check are options of the Rust indexer only.
   */
  @Test
  public void rustIndexerSaysWhatMemoryIsMissing() throws Exception {
    File dump = copy(sampleDump(), "short");
    String plenty = Long.toString(1L << 40);

    Run run = indexer(dump, "1", plenty);
    Assert.assertEquals(run.out, 4, run.exit);
    Assert.assertTrue(run.out, run.out.contains("--low-memory lets it use the system's swap"));
    Assert.assertEquals(List.of(dump.getName()), new ArrayList<>(files(dump.getParentFile()).keySet()));

    run = indexer(dump, "1", "1", "--low-memory");
    Assert.assertEquals(run.out, 4, run.exit);
    Assert.assertTrue(run.out, run.out.contains("short: add swap"));

    run = indexer(dump, "1", plenty, "--low-memory");
    Assert.assertEquals(run.out, 0, run.exit);
    Assert.assertTrue(run.out, run.out.contains("low memory: about "));

    run = indexer(dump, "1", "1", "--no-memory-check");
    Assert.assertEquals(run.out, 0, run.exit);

    Run usage = parse("--low-memory", dump.getPath());
    Assert.assertEquals(usage.err, 2, usage.exit);
    Assert.assertTrue(usage.err, usage.err.contains("--low-memory needs --rust"));
  }

  /**
   * The report of --report has MAT's leak suspects (find_leaks as the Leak Suspects report runs it, at 10% of the
   * heap) and biggest objects (top_consumers, over 1%), with the retained sizes of MAT's snapshot.
   */
  /** The platform as the jar names the folders of its Rust indexers. */
  private static String platform() {
    String os = System.getProperty("os.name").toLowerCase(Locale.ROOT);
    String arch = System.getProperty("os.arch").toLowerCase(Locale.ROOT);
    String o = os.startsWith("windows") ? "windows" : os.startsWith("mac") ? "macos" : "linux";
    String a = arch.equals("amd64") || arch.equals("x86_64") ? "x86_64" : arch.equals("arm64") ? "aarch64" : arch;
    return o + "-" + a;
  }

  @Test
  public void rustWithoutAPathRunsTheIndexerTheJarCarries() throws Exception {
    String name = platform().startsWith("windows") ? "hprof-indexer.exe" : "hprof-indexer";
    Assume.assumeNotNull("the jar carries no Rust indexer for " + platform(),
        ParseCommand.class.getResource("/hprof-indexer/" + platform() + "/" + name));
    Assume.assumeTrue("MAT_RUST_INDEXER is set", System.getenv("MAT_RUST_INDEXER") == null);
    Path cache = directory.resolve("cache");
    System.setProperty("mat-calcite-mcp.cache", cache.toString());
    try {
      File dump = copy(sampleDump(), "bundled");
      // the dump right after --rust is a dump, not the indexer's path
      Run run = parse("--rust", dump.getAbsolutePath());
      Assert.assertEquals(run.out + run.err, 0, run.exit);
      Assert.assertTrue(run.out, run.out.contains("(bundled for " + platform() + ")"));
      Assert.assertFalse(run.out, run.out.contains("Java parser"));
      Path copy;
      try (Stream<Path> files = Files.list(cache)) {
        Path folder = files.filter(p -> p.getFileName().toString().startsWith("hprof-indexer-")).findFirst()
            .orElseThrow();
        copy = folder.resolve(name);
      }
      Assert.assertTrue(run.out, run.out.contains("Rust indexer: " + copy + " (bundled for "));
      Assert.assertTrue(copy.toString(), Files.isExecutable(copy));

      // a copy that does not hold the jar's program is written again
      Files.write(copy, new byte[] {1, 2, 3});
      run = parse("--rust", "--report", "--force", dump.getAbsolutePath());
      Assert.assertEquals(run.out + run.err, 0, run.exit);
      Assert.assertTrue(run.out, run.out.contains("Report: "));
      Assert.assertTrue(Files.size(copy) > 3);
    } finally {
      System.clearProperty("mat-calcite-mcp.cache");
    }
  }

  @Test
  public void rustIndexerWritesAReportWithMatsSuspectsAndBiggestObjects() throws Exception {
    String rust = rustIndexer();
    File dump = copy(sampleDump(), "report");
    Run usage = parse("--report", dump.getAbsolutePath());
    Assert.assertEquals(usage.err, 2, usage.exit);
    Assert.assertTrue(usage.err, usage.err.contains("--report needs --rust"));
    usage = parse("--rust", rust, "--identical-objects", dump.getAbsolutePath());
    Assert.assertEquals(usage.err, 2, usage.exit);
    Assert.assertTrue(usage.err, usage.err.contains("--identical-objects needs --report"));
    Run run = parse("--rust", rust, "--report", dump.getAbsolutePath());
    Assert.assertEquals(run.out + run.err, 0, run.exit);
    Path reportFile = Path.of(prefix(dump) + "report.md");
    Assert.assertTrue(run.out, run.out.contains("Report: " + reportFile));
    String report = Files.readString(reportFile);
    Assert.assertTrue(report, report.contains("## Identical objects\n\nNot looked for: `--identical-objects` adds"));
    for (String section : List.of("## Overview", "## Leak suspects", "## Top consumers", "## Class histogram",
        "## Duplicate strings", "## Duplicate classes", "## Threads")) {
      Assert.assertTrue(section, report.contains("\n" + section + "\n"));
    }
    ISnapshot snapshot = SnapshotFactory.openSnapshot(dump, new HashMap<>(), new VoidProgressListener());
    try {
      // the system properties as MAT reads them, and the threads with their names, states and stacks
      IClass system = snapshot.getClassesByName("java.lang.System", false).iterator().next();
      IObject props = (IObject) system.resolveValue("props");
      for (String key : List.of("java.version", "user.dir", "sun.java.command")) {
        String row = "| `" + key + "` | " + propertyOf(snapshot, props, key) + " |";
        Assert.assertTrue(row + "\n" + report, report.contains(row));
      }
      Assert.assertTrue(report, report.contains("| `java.lang.Thread` @ 0x7bfe63df0 \"main\" | RUNNABLE | no | "));
      Assert.assertTrue(report, report.contains("### Thread `java.lang.Thread` @ 0x7bfe63df0 \"main\""));
      Assert.assertTrue(report, report.contains("at java.lang.OutOfMemoryError.<init>()V (OutOfMemoryError.java:48)"));
      assertReportMatchesMat(report, snapshot);
    } finally {
      SnapshotFactory.dispose(snapshot);
    }
  }

  /**
   * The HPROF dumps of MAT's own tests (plugins/org.eclipse.mat.tests/dumps of a MAT checkout, from the system property
   * {@code mat.test.dumps}): JDK 5 to 9, 32 and 64 bit, with and without compressed references, written by the JVM
   * and by the hprof agent. The tests that use them are skipped when the folder is missing.
   */
  private static File matTestDumps() {
    File dir = new File(System.getProperty("mat.test.dumps", ""));
    Assume.assumeTrue("no MAT test dumps at " + dir, dir.isDirectory());
    return dir;
  }

  /** The dumps of MAT's tests that hold one HPROF dump, uncompressed. */
  private static final List<String> MAT_SINGLE_DUMPS = List.of("oracle_jdk7_21_x64.hprof", "oracle_jdk8_05_x64.hprof",
      "oracle_jdk9_01_x64.hprof", "sun_jdk5_13_x32.hprof", "sun_jdk5_64bit.hprof", "sun_jdk6_18_x32.hprof",
      "sun_jdk6_18_x64.hprof", "sun_jdk6_30_x64_compressedOops.hprof", "sun_jdk6_30_x64_nocompressedOops.hprof",
      "sun_jdk6_32bit.hprof");

  @Test
  public void matTestDumpsGetTheIndexesMatBuilds() throws Exception {
    File dir = matTestDumps();
    for (String name : MAT_SINGLE_DUMPS) {
      compareWithMatIn(name + "/java/", new File(dir, name));
    }
  }

  /** And through the Rust indexer, whose report has MAT's suspects. */
  @Test
  public void matTestDumpsGetTheIndexesMatBuildsWithTheRustIndexer() throws Exception {
    String rust = rustIndexer();
    File dir = matTestDumps();
    for (String name : MAT_SINGLE_DUMPS) {
      File dump = compareWithMatIn(name + "/rust/", new File(dir, name), "--rust", rust, "--report",
          "--identical-objects");
      String report = Files.readString(Path.of(prefix(dump) + "report.md"));
      ISnapshot snapshot = SnapshotFactory.openSnapshot(dump, new HashMap<>(), new VoidProgressListener());
      try {
        assertReportMatchesMat(report, snapshot);
      } finally {
        SnapshotFactory.dispose(snapshot);
      }
    }
  }

  /**
   * A file of two dumps (the hprof agent's) and a gzipped dump are not for the Rust indexer: it says so, and the Java
   * side goes on as without it, with no report. Of two dumps, MAT indexes the one MAT_HPROF_DUMP_NR names, so the
   * command asks for it.
   */
  @Test
  public void rustIndexerLeavesDumpsItDoesNotHandleToTheOtherParsers() throws Exception {
    String rust = rustIndexer();
    File dir = matTestDumps();
    File two = copy(new File(dir, "oracle_jdk7_21_hprofagent.hprof"), "two");
    Run run = parse("--rust", rust, "--report", two.getAbsolutePath());
    Assert.assertEquals(run.out + run.err, 1, run.exit);
    Assert.assertTrue(run.out, run.out.contains("the Rust indexer does not handle the dump: the file holds 2 heap dumps"));
    Assert.assertTrue(run.out, run.out.contains("No report: "));
    Assert.assertTrue(run.err, run.err.contains("the file holds 2 heap dumps: choose one with -DMAT_HPROF_DUMP_NR=#1"));
    Assert.assertEquals(Map.of(two.getName(), two.lastModified()).keySet(),
        files(two.getParentFile()).keySet().stream().filter(n -> !n.endsWith(".log.index"))
            .collect(java.util.stream.Collectors.toSet()));

    File gzipped = copy(new File(dir, "openjdk_jdk11_04_x64.hprof.gz"), "gzipped");
    run = parse("--rust", rust, "--report", gzipped.getAbsolutePath());
    Assert.assertEquals(run.out + run.err, 0, run.exit);
    Assert.assertTrue(run.out, run.out.contains("with MAT's parser"));
    Assert.assertTrue(run.out, run.out.contains("No report: "));
    Assert.assertFalse(run.out, run.out.contains("Report: "));
  }

  /** An object that a leak test keeps many of. */
  static final class LeakItem {
    final byte[] payload = new byte[300];
  }

  /** Holds the second list of leak items, so that each item has two holders and is at the top of the dominators. */
  static List<LeakItem> otherHolder;

  /**
   * The accumulation points of the report's suspects are those MAT's find_leaks gives, for a class suspect too: many
   * items, each in two lists (one a local variable, one in a static field), whose common path MAT follows.
   */
  @Test
  public void rustIndexerReportHasMatsAccumulationPoints() throws Exception {
    String rust = rustIndexer();
    List<LeakItem> local = new ArrayList<>();
    otherHolder = new ArrayList<>();
    for (int i = 0; i < 200_000; i++) {
      LeakItem item = new LeakItem();
      local.add(item);
      otherHolder.add(item);
    }
    File dump = directory.resolve("leak").toFile();
    Files.createDirectories(dump.toPath());
    dump = new File(dump, "leak.hprof");
    ManagementFactory.getPlatformMBeanServer().invoke(new ObjectName("com.sun.management:type=HotSpotDiagnostic"),
        "dumpHeap", new Object[] {dump.getAbsolutePath(), Boolean.TRUE},
        new String[] {String.class.getName(), boolean.class.getName()});
    java.lang.ref.Reference.reachabilityFence(local);
    otherHolder = null;

    Run run = parse("--rust", rust, "--report", "--identical-objects", dump.getAbsolutePath());
    Assert.assertEquals(run.out + run.err, 0, run.exit);
    String report = Files.readString(Path.of(prefix(dump) + "report.md"));
    ISnapshot snapshot = SnapshotFactory.openSnapshot(dump, new HashMap<>(), new VoidProgressListener());
    try {
      assertReportMatchesMat(report, snapshot);
      Assert.assertTrue(report, report.contains("instances of `" + LeakItem.class.getName() + "` retain "));
      Assert.assertTrue(report, report.contains("— on the path of 200,000 instances"));
    } finally {
      SnapshotFactory.dispose(snapshot);
    }
  }

  /** A property of a JDK 8 {@code java.util.Properties}, looked up in its hash table with MAT's object model. */
  private static String propertyOf(ISnapshot snapshot, IObject props, String key) throws SnapshotException {
    IObjectArray table = (IObjectArray) props.resolveValue("table");
    for (long address : table.getReferenceArray()) {
      for (IObject e = address == 0 ? null : snapshot.getObject(snapshot.mapAddressToId(address)); e != null;
          e = (IObject) e.resolveValue("next")) {
        if (key.equals(((IObject) e.resolveValue("key")).getClassSpecificName())) {
          return ((IObject) e.resolveValue("value")).getClassSpecificName();
        }
      }
    }
    throw new AssertionError("no property " + key);
  }

  /**
   * The report's numbers are MAT's: used heap, the suspects of find_leaks at 10% (single objects with their retained
   * size, classes with their instance count and retained size) and their accumulation points, and the biggest objects
   * of top_consumers (over 1%).
   */
  private static void assertReportMatchesMat(String report, ISnapshot snapshot) throws Exception {
    for (String section : List.of("## Overview", "## Leak suspects", "## Top consumers", "## Class histogram",
        "## Duplicate strings", "## Duplicate classes", "## Threads")) {
      Assert.assertTrue(section, report.contains("\n" + section + "\n"));
    }
    long heap = snapshot.getSnapshotInfo().getUsedHeapSize();
    Assert.assertTrue(report, report.contains("| Used heap (reachable objects) | " + bytes(heap)));
    int[] top = snapshot.getImmediateDominatedIds(-1);
    int k = 0;
    int rank = 1;
    for (; k < top.length && snapshot.getRetainedHeapSize(top[k]) > heap * 10 / 100; k++, rank++) {
      String suspect = "### Suspect " + rank + ": one instance retains " + bytes(snapshot.getRetainedHeapSize(top[k]));
      Assert.assertTrue(suspect + "\n" + report, report.contains(suspect));
      Assert.assertTrue(report, report.contains("- Object: " + label(snapshot, top[k])));
    }
    Map<String, long[]> groups = new TreeMap<>();
    for (int i = k; i < top.length; i++) {
      long[] g = groups.computeIfAbsent(snapshot.getClassOf(top[i]).getName(), c -> new long[2]);
      g[0]++;
      g[1] += snapshot.getRetainedHeapSize(top[i]);
    }
    int classSuspects = 0;
    for (Map.Entry<String, long[]> g : groups.entrySet()) {
      if (g.getValue()[1] > heap * 10 / 100) {
        classSuspects++;
        String suspect = String.format(Locale.ROOT, ": %,d instances of `%s` retain %s", g.getValue()[0],
            g.getKey(), bytes(g.getValue()[1]));
        Assert.assertTrue(suspect + "\n" + report, report.contains(suspect));
      }
    }
    Assert.assertEquals(report, rank - 1 + classSuspects, report.split("\n### Suspect ", -1).length - 1);
    for (int x : top) {
      long retained = snapshot.getRetainedHeapSize(x);
      if (retained <= heap / 100) {
        break;
      }
      String row = "| " + label(snapshot, x) + " | " + bytes(snapshot.getHeapSize(x)) + " | " + bytes(retained)
          + " |";
      Assert.assertTrue(row + "\n" + report, report.contains(row));
    }
    assertDuplicatesMatchMat(report, snapshot);

    // the accumulation points of MAT's find_leaks
    IResult result = SnapshotQuery.lookup("find_leaks", snapshot).setArgument("threshold_percent", 10)
        .execute(new VoidProgressListener());
    if (!(result instanceof IResultTable table)) {
      Assert.assertTrue(report, report.contains("No suspect: "));
      return;
    }
    List<ContextProvider> contexts = table.getResultMetaData().getContextProviders();
    Assert.assertEquals(report, table.getRowCount(), report.split("\n### Suspect ", -1).length - 1);
    for (int i = 0; i < table.getRowCount(); i++) {
      Object row = table.getRow(i);
      IContextObject suspect = contexts.get(0).getContext(row);
      IContextObject point = contexts.get(1).getContext(row);
      if (suspect instanceof IContextObjectSet set && set.getObjectIds().length > 1) {
        // the context of a class suspect is its class: its instances are the set
        String className = snapshot.getClassOf(set.getObjectIds()[0]).getName();
        Assert.assertTrue(className + "\n" + report, report.contains(" instances of `" + className + "` retain "));
        String expected = point == null || point.getObjectId() < 0 ? "Accumulation point: none"
            : "Accumulation point: " + label(snapshot, point.getObjectId()) + ", retaining";
        Assert.assertTrue(expected + "\n" + report, report.contains(expected));
      } else if (point != null && point.getObjectId() >= 0 && point.getObjectId() != suspect.getObjectId()) {
        String expected = "- Accumulation point: " + label(snapshot, point.getObjectId()) + ", retaining";
        Assert.assertTrue(expected + "\n" + report, report.contains(expected));
      }
    }
  }

  /** The duplicate strings and classes of the report are those of MAT's group_by_value and duplicate_classes. */
  private static void assertDuplicatesMatchMat(String report, ISnapshot snapshot) throws Exception {
    org.eclipse.mat.collect.ArrayInt strings = new org.eclipse.mat.collect.ArrayInt();
    for (IClass c : snapshot.getClassesByName("java.lang.String", false)) {
      strings.addAll(c.getObjectIds());
    }
    IResultTable values = (IResultTable) SnapshotQuery.lookup("group_by_value", snapshot)
        .setArgument("objects", strings.toArray()).execute(new VoidProgressListener());
    long duplicated = 0;
    long copies = 0;
    List<String> listed = new ArrayList<>();
    for (int i = 0; i < values.getRowCount(); i++) {
      Object row = values.getRow(i);
      long count = ((Number) values.getColumnValue(row, 1)).longValue();
      if (count > 1) {
        duplicated++;
        copies += count;
      }
      if (count >= 10) {
        Object value = values.getColumnValue(row, 0);
        String text = value == null ? "<null>" : "\"" + reportText(value.toString()).replace("|", "\\|") + "\"";
        listed.add("| " + text + " | " + String.format(Locale.ROOT, "%,d", count) + " |");
      }
    }
    String header = String.format(Locale.ROOT, "%,d strings; %,d of them hold one of %,d values that more than one",
        strings.size(), copies, duplicated);
    Assert.assertTrue(header + "\n" + report, report.contains(header));
    // the report lists the 30 that would free the most
    if (listed.size() <= 30) {
      for (String row : listed) {
        Assert.assertTrue(row + "\n" + report, report.contains(row));
      }
    }
    if (listed.isEmpty()) {
      Assert.assertTrue(report, report.contains("No value is held by 10 strings or more."));
    }

    assertIdenticalObjectsMatchMat(report, snapshot);

    IResult classes = SnapshotQuery.lookup("duplicate_classes", snapshot).execute(new VoidProgressListener());
    List<?> names = ((org.eclipse.mat.query.IResultTree) classes).getElements();
    if (names.isEmpty()) {
      Assert.assertTrue(report, report.contains("No class name is defined by more than one class loader."));
    } else {
      int all = names.stream().mapToInt(n -> ((List<?>) n).size()).sum();
      String expected = String.format(Locale.ROOT,
          "%,d class names are each defined by more than one class loader (MAT's Duplicate Classes), %,d classes",
          names.size(), all);
      Assert.assertTrue(expected + "\n" + report, report.contains(expected));
    }
  }

  /**
   * Identical objects, from MAT's field values of each instance: the same class and equal values, a reference equal
   * when it is to the same address. Strings, java.lang.Class instances and instances without fields are left out.
   */
  private static void assertIdenticalObjectsMatchMat(String report, ISnapshot snapshot) throws Exception {
    if (report.contains("## Identical objects\n\nNot looked for")) {
      return;
    }
    Map<List<Object>, long[]> alike = new HashMap<>();
    for (int id = 0; id < snapshot.getSnapshotInfo().getNumberOfObjects(); id++) {
      if (snapshot.isArray(id) || snapshot.isClass(id)
          || !(snapshot.getObject(id) instanceof org.eclipse.mat.snapshot.model.IInstance instance)) {
        continue;
      }
      String className = instance.getClazz().getName();
      if (instance.getFields().isEmpty() || className.equals("java.lang.String") || className.equals("java.lang.Class")
          || instance.getObjectAddress() == 0) {
        continue;
      }
      List<Object> key = new ArrayList<>();
      key.add(instance.getClazz().getObjectId());
      for (org.eclipse.mat.snapshot.model.Field f : instance.getFields()) {
        Object v = f.getValue();
        key.add(v instanceof org.eclipse.mat.snapshot.model.ObjectReference ref ? "@" + ref.getObjectAddress() : v);
      }
      long[] group = alike.computeIfAbsent(key, k -> new long[2]);
      group[0]++;
      group[1] = instance.getUsedHeapSize();
    }
    long copies = 0;
    long values = 0;
    long freed = 0;
    for (long[] group : alike.values()) {
      if (group[0] > 1) {
        values++;
        copies += group[0] - 1;
        freed += (group[0] - 1) * group[1];
      }
    }
    if (values == 0) {
      Assert.assertTrue(report, report.contains("No two objects of a class have the same field values."));
      return;
    }
    String expected = String.format(Locale.ROOT, "%,d objects are copies of another object of their class, of %,d"
        + " distinct values", copies, values);
    Assert.assertTrue(expected + "\n" + report, report.contains(expected));
    Assert.assertTrue(bytes(freed) + "\n" + report, report.contains("would free about " + bytes(freed) + " ("));
  }

  /**
   * A name as the report writes it, from MAT's text: MAT writes every character outside printable ASCII as \\unnnn,
   * the report only control characters (and backquotes as quotes), and cuts a name at 80 characters, then "...".
   */
  private static String reportText(String mat) {
    StringBuilder chars = new StringBuilder();
    java.util.regex.Matcher m = java.util.regex.Pattern.compile("\\\\u([0-9a-f]{4})").matcher(mat);
    int at = 0;
    while (m.find()) {
      chars.append(mat, at, m.start()).append((char) Integer.parseInt(m.group(1), 16));
      at = m.end();
    }
    chars.append(mat.substring(at));
    String text = chars.toString();
    boolean cut = text.endsWith("...") && text.codePointCount(0, text.length() - 3) > 80;
    if (text.codePointCount(0, text.length()) > 80 && !text.endsWith("...") || cut) {
      text = text.substring(0, text.offsetByCodePoints(0, 80)) + "...";
    }
    StringBuilder out = new StringBuilder();
    text.codePoints().forEach(c -> {
      if (Character.isISOControl(c)) {
        out.append(String.format("\\u%04x", c));
      } else {
        out.appendCodePoint(c == '`' ? '\'' : c);
      }
    });
    return out.toString();
  }

  /** Bytes as the report writes them: "1,234 B", and above 1 KiB the binary unit too. */
  private static String bytes(long b) {
    String s = String.format(Locale.ROOT, "%,d B", b);
    String[] units = {"KiB", "MiB", "GiB", "TiB"};
    double v = b;
    String unit = null;
    for (String u : units) {
      if (Math.abs(v) < 1024) {
        break;
      }
      v /= 1024;
      unit = u;
    }
    return unit == null ? s : String.format(Locale.ROOT, "%s (%.1f %s)", s, v, unit);
  }

  /** An object as the report names it, with the name of a thread or the text of a string as MAT gives them. */
  private static String label(ISnapshot snapshot, int id) throws SnapshotException {
    IObject o = snapshot.getObject(id);
    String address = "0x" + Long.toHexString(o.getObjectAddress());
    if (o instanceof IClass c) {
      return "class `" + c.getName() + "` @ " + address;
    }
    String label = "`" + o.getClazz().getName() + "` @ " + address;
    String name = null;
    if (o.getClazz().doesExtend("java.lang.Thread") || o.getClazz().getName().equals("java.lang.String")) {
      name = o.getClassSpecificName();
    } else if (o.getClazz().doesExtend("java.lang.ClassLoader") && o.resolveValue("name") instanceof IObject n) {
      name = n.getClassSpecificName();
    }
    return name == null || name.isEmpty() ? label : label + " \"" + reportText(name) + "\"";
  }

  @Test
  public void dumpOfThisJvmGetsTheIndexesMatBuildsWithTheRustIndexer() throws Exception {
    String rust = rustIndexer();
    compareWithMat(dumpOfThisJvm(), "--rust", rust);
  }

  /**
   * A dump of this JVM, with garbage (not a live-only dump), threads holding locals, objects of a class loaded by a
   * class loader of its own, and weak and soft references.
   */
  @Test
  public void dumpOfThisJvmGetsTheIndexesMatBuilds() throws Exception {
    compareWithMat(dumpOfThisJvm());
  }

  private File dumpOfThisJvm() throws Exception {
    File dump = directory.resolve("self.hprof").toFile();
    Object[] keep = new Object[4];
    URLClassLoader loader = new URLClassLoader(new URL[] {directory.toUri().toURL()}, null);
    keep[0] = loader;
    keep[1] = new WeakReference<>(new byte[10_000]);
    keep[2] = new SoftReference<>(new ArrayList<>(List.of("a", "b", new int[7])));
    keep[3] = Class.forName("java.util.ArrayList", true, loader).getDeclaredConstructor().newInstance();
    CountDownLatch holding = new CountDownLatch(2);
    CountDownLatch done = new CountDownLatch(1);
    List<Thread> threads = new ArrayList<>();
    for (int i = 0; i < 2; i++) {
      int k = i;
      Thread t = new Thread(() -> {
        Object local = new long[100 + k];
        holding.countDown();
        try {
          done.await();
        } catch (InterruptedException e) {
          Thread.currentThread().interrupt();
        }
        if (local.hashCode() == 42) {
          System.out.println(local);
        }
      }, "parse-test-" + i);
      t.setDaemon(true);
      t.start();
      threads.add(t);
    }
    try {
      holding.await();
      System.gc();
      for (int i = 0; i < 1000; i++) {
        keep[3].hashCode();
        Object garbage = new Object[] {"garbage" + i, new int[i % 20]};
        garbage.hashCode();
      }
      ManagementFactory.getPlatformMBeanServer().invoke(new ObjectName("com.sun.management:type=HotSpotDiagnostic"),
          "dumpHeap", new Object[] {dump.getAbsolutePath(), Boolean.FALSE},
          new String[] {String.class.getName(), boolean.class.getName()});
    } finally {
      done.countDown();
      for (Thread t : threads) {
        t.join();
      }
      loader.close();
    }
    Assert.assertNotNull(keep[1]);
    return dump;
  }

  private void compareWithMat(File original, String... options) throws Exception {
    compareWithMatIn("", original, options);
  }

  /** Compares, in the folder {@code folder} of the test directory; returns the dump the command indexed. */
  private File compareWithMatIn(String folder, File original, String... options) throws Exception {
    File byMat = copy(original, folder + "mat");
    File byCommand = copy(original, folder + "command");

    // MAT's own parse
    SnapshotFactory.dispose(SnapshotFactory.openSnapshot(byMat, new HashMap<>(), new VoidProgressListener()));

    List<String> args = new ArrayList<>(List.of(options));
    args.add(byCommand.getAbsolutePath());
    Run run = parse(args.toArray(new String[0]));
    Assert.assertEquals(run.out + run.err, 0, run.exit);
    Assert.assertFalse(run.out, run.out.contains("MAT's own parser"));
    Assert.assertFalse(run.out, run.out.contains("Rust indexer does not handle"));
    Assert.assertTrue(run.out, run.out.contains("Indexed "));

    String matPrefix = prefix(byMat);
    String commandPrefix = prefix(byCommand);
    for (String suffix : SAME_BYTES) {
      // a dump without stack traces has no threads file
      Assert.assertEquals(suffix, Files.exists(Path.of(matPrefix + suffix)), Files.exists(Path.of(commandPrefix + suffix)));
      if (Files.exists(Path.of(matPrefix + suffix))) {
        Assert.assertArrayEquals(suffix, Files.readAllBytes(Path.of(matPrefix + suffix)),
            Files.readAllBytes(Path.of(commandPrefix + suffix)));
      }
    }
    Map<String, Long> before = files(byCommand.getParentFile());
    Assert.assertFalse(before.toString(), before.keySet().stream().anyMatch(n -> n.contains("tmp")
        || n.contains("lock")));

    ISnapshot expected = SnapshotFactory.openSnapshot(byMat, new HashMap<>(), new VoidProgressListener());
    try {
      long start = System.nanoTime();
      ISnapshot actual = SnapshotFactory.openSnapshot(byCommand, new HashMap<>(), new VoidProgressListener());
      try {
        System.out.printf("opened from the index files in %.2f s%n", (System.nanoTime() - start) / 1e9);
        // Opened from the files, not parsed again: MAT marks a snapshot it reads from its index files, and a parse
        // would have rewritten them
        Assert.assertEquals(Boolean.TRUE, actual.getSnapshotInfo().getProperty("$reopened"));
        Map<String, Long> after = files(byCommand.getParentFile());
        after.remove(byCommand.getName().replace(".hprof", ".log.index"));
        before.remove(byCommand.getName().replace(".hprof", ".log.index"));
        Assert.assertEquals(before, after);
        compare(expected, actual);
      } finally {
        SnapshotFactory.dispose(actual);
      }
    } finally {
      SnapshotFactory.dispose(expected);
    }
    return byCommand;
  }

  /** The two snapshots must give the same answers, object by object. */
  private static void compare(ISnapshot expected, ISnapshot actual) throws SnapshotException {
    Assert.assertEquals(expected.getSnapshotInfo().getNumberOfObjects(), actual.getSnapshotInfo().getNumberOfObjects());
    Assert.assertEquals(expected.getSnapshotInfo().getNumberOfClasses(), actual.getSnapshotInfo().getNumberOfClasses());
    Assert.assertEquals(expected.getSnapshotInfo().getNumberOfClassLoaders(),
        actual.getSnapshotInfo().getNumberOfClassLoaders());
    Assert.assertEquals(expected.getSnapshotInfo().getNumberOfGCRoots(), actual.getSnapshotInfo().getNumberOfGCRoots());
    Assert.assertEquals(expected.getSnapshotInfo().getUsedHeapSize(), actual.getSnapshotInfo().getUsedHeapSize());
    Assert.assertEquals(expected.getSnapshotInfo().getIdentifierSize(), actual.getSnapshotInfo().getIdentifierSize());
    Assert.assertEquals(expected.getSnapshotInfo().getJvmInfo(), actual.getSnapshotInfo().getJvmInfo());
    Assert.assertEquals(expected.getSnapshotInfo().getCreationDate(), actual.getSnapshotInfo().getCreationDate());
    for (String property : new String[] {"$useCompressedOops", "$heapFormat"}) {
      Assert.assertEquals(property, expected.getSnapshotInfo().getProperty(property),
          actual.getSnapshotInfo().getProperty(property));
    }
    Assert.assertEquals(records(expected), records(actual));

    for (IClass e : expected.getClasses()) {
      IClass a = (IClass) actual.getObject(e.getObjectId());
      String name = e.getName();
      Assert.assertEquals(name, e.getName(), a.getName());
      Assert.assertEquals(name, e.getObjectAddress(), a.getObjectAddress());
      Assert.assertEquals(name, e.getNumberOfObjects(), a.getNumberOfObjects());
      Assert.assertEquals(name, e.getHeapSizePerInstance(), a.getHeapSizePerInstance());
      Assert.assertEquals(name, e.getClassLoaderId(), a.getClassLoaderId());
      Assert.assertEquals(name, e.getSuperClass() == null ? -1 : e.getSuperClass().getObjectId(),
          a.getSuperClass() == null ? -1 : a.getSuperClass().getObjectId());
      Assert.assertArrayEquals(name, e.getObjectIds(), a.getObjectIds());
      Assert.assertEquals(name, e.getRetainedHeapSizeOfObjects(false, false, null),
          a.getRetainedHeapSizeOfObjects(false, false, null));
    }

    int[] roots = expected.getGCRoots();
    Assert.assertArrayEquals(roots, actual.getGCRoots());
    for (int root : roots) {
      Assert.assertEquals(describe(expected.getGCRootInfo(root)), describe(actual.getGCRootInfo(root)));
      for (GCRootInfo info : expected.getGCRootInfo(root)) {
        if (info.getType() == GCRootInfo.Type.THREAD_OBJ) {
          Assert.assertEquals(describe(expected.getThreadStack(root)), describe(actual.getThreadStack(root)));
        }
      }
    }

    for (int id = 0; id < expected.getSnapshotInfo().getNumberOfObjects(); id++) {
      Assert.assertEquals(expected.mapIdToAddress(id), actual.mapIdToAddress(id));
      Assert.assertEquals(expected.getClassOf(id).getObjectId(), actual.getClassOf(id).getObjectId());
      Assert.assertEquals(expected.getHeapSize(id), actual.getHeapSize(id));
      Assert.assertEquals(expected.getRetainedHeapSize(id), actual.getRetainedHeapSize(id));
      Assert.assertEquals(expected.isArray(id), actual.isArray(id));
      Assert.assertArrayEquals(expected.getOutboundReferentIds(id), actual.getOutboundReferentIds(id));
      Assert.assertArrayEquals(expected.getInboundRefererIds(id), actual.getInboundRefererIds(id));
      Assert.assertEquals(expected.getImmediateDominatorId(id), actual.getImmediateDominatorId(id));
      Assert.assertArrayEquals(expected.getImmediateDominatedIds(id), actual.getImmediateDominatedIds(id));
    }
    Assert.assertArrayEquals(expected.getImmediateDominatedIds(-1), actual.getImmediateDominatedIds(-1));
    for (IClass loaderClass : expected.getClassesByName("java.lang.ClassLoader", true)) {
      for (int id : loaderClass.getObjectIds()) {
        IObject e = expected.getObject(id);
        IObject a = actual.getObject(id);
        Assert.assertEquals(e.getDisplayName(), a.getDisplayName());
      }
    }
  }

  private static List<String> records(ISnapshot snapshot) {
    List<String> result = new ArrayList<>();
    Object histogram = snapshot.getSnapshotInfo().getProperty(UnreachableObjectsHistogram.class.getName());
    if (histogram instanceof UnreachableObjectsHistogram) {
      for (UnreachableObjectsHistogram.Record r : ((UnreachableObjectsHistogram) histogram).getRecords()) {
        result.add(r.getClassName() + " " + r.getClassAddress() + " " + r.getObjectCount() + " "
            + r.getShallowHeapSize());
      }
    }
    return result;
  }

  private static String describe(GCRootInfo[] infos) {
    StringBuilder sb = new StringBuilder();
    for (GCRootInfo info : infos) {
      sb.append(info.getObjectId()).append(' ').append(info.getObjectAddress()).append(' ').append(info.getType())
          .append(' ').append(info.getContextId()).append(' ').append(info.getContextAddress()).append(';');
    }
    return sb.toString();
  }

  private static String describe(IThreadStack stack) {
    if (stack == null) {
      return "none";
    }
    StringBuilder sb = new StringBuilder();
    for (IStackFrame frame : stack.getStackFrames()) {
      sb.append(frame.getText()).append(' ').append(Arrays.toString(frame.getLocalObjectsIds())).append('\n');
    }
    return sb.toString();
  }

  @Test
  public void existingIndexFilesAreKeptUnlessForced() throws Exception {
    File dump = copy(sampleDump(), "existing");
    String prefix = prefix(dump);
    Path index = Path.of(prefix + "index");
    Files.writeString(index, "not an index");

    Run refused = parse(dump.getAbsolutePath());
    Assert.assertEquals(1, refused.exit);
    Assert.assertTrue(refused.err, refused.err.contains("already exist") && refused.err.contains("--force"));
    Assert.assertEquals("not an index", Files.readString(index));

    Run forced = parse("--force", dump.getAbsolutePath());
    Assert.assertEquals(forced.err, 0, forced.exit);
    ISnapshot snapshot = SnapshotFactory.openSnapshot(dump, new HashMap<>(), new VoidProgressListener());
    try {
      Assert.assertEquals(Boolean.TRUE, snapshot.getSnapshotInfo().getProperty("$reopened"));
      Assert.assertEquals(15540, snapshot.getSnapshotInfo().getNumberOfObjects());
    } finally {
      SnapshotFactory.dispose(snapshot);
    }
  }

  @Test
  public void gzippedDumpGoesToMatsParser() throws Exception {
    Path dir = Files.createDirectories(directory.resolve("gzip"));
    File gz = dir.resolve("sample.hprof.gz").toFile();
    try (OutputStream out = new GZIPOutputStream(Files.newOutputStream(gz.toPath()))) {
      Files.copy(sampleDump().toPath(), out);
    }
    Run run = parse(gz.getAbsolutePath());
    Assert.assertEquals(run.err, 0, run.exit);
    Assert.assertTrue(run.out, run.out.contains("Using MAT's own parser, because the dump is gzip-compressed"));
    Assert.assertTrue(files(dir.toFile()).toString(), new File(dir.toFile(), "sample.index").isFile());
  }

  @Test
  public void truncatedDumpFailsAndLeavesNoFiles() throws Exception {
    Path dir = Files.createDirectories(directory.resolve("truncated"));
    byte[] bytes = Files.readAllBytes(sampleDump().toPath());
    Path dump = dir.resolve("truncated.hprof");
    Files.write(dump, Arrays.copyOf(bytes, bytes.length - 1000));
    Run run = parse(dump.toString());
    Assert.assertEquals(1, run.exit);
    Assert.assertTrue(run.err, run.err.contains("truncated"));
    Assert.assertEquals(Map.of("truncated.hprof", dump.toFile().lastModified()), files(dir.toFile()));
  }

  @Test
  public void otherFilesAreRejected() throws Exception {
    Path file = Files.writeString(directory.resolve("notes.hprof"), "not a heap dump");
    Run run = parse(file.toString());
    Assert.assertEquals(1, run.exit);
    Assert.assertTrue(run.err, run.err.contains("not an HPROF heap dump"));

    Run missing = parse(directory.resolve("missing.hprof").toString());
    Assert.assertEquals(1, missing.exit);

    Run usage = parse();
    Assert.assertEquals(2, usage.exit);
    Assert.assertTrue(usage.err, usage.err.contains("usage:"));
  }
}
