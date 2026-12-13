package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.File;
import java.io.IOException;
import java.io.PrintStream;
import java.nio.ByteBuffer;
import java.nio.channels.FileChannel;
import java.nio.channels.FileLock;
import java.nio.channels.OverlappingFileLockException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.StandardOpenOption;
import java.nio.file.attribute.FileTime;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.regex.Pattern;
import java.util.stream.Stream;

import org.eclipse.mat.SnapshotException;
import org.eclipse.mat.parser.model.ClassImpl;
import org.eclipse.mat.snapshot.ISnapshot;
import org.eclipse.mat.snapshot.SnapshotFactory;
import org.eclipse.mat.util.IProgressListener;

/**
 * {@code --parse}: builds MAT's index files for heap dumps from the command line, so that the MCP server (or MAT)
 * later opens them without parsing. Uses {@link FastParser} where it can, MAT's own parser otherwise, and says which.
 *
 * <p>The files are built in a work directory next to the dump and moved into place only when complete, the master
 * {@code .index} file last, since that is the file whose presence tells MAT a dump is indexed. A failure leaves no
 * index files behind. Existing index files are not replaced unless {@code --force} is given.
 */
public final class ParseCommand {
  public static final String OPTION = "--parse";

  private static final String USAGE = String.join(System.lineSeparator(),
      "usage: java -jar mat-calcite-mcp.jar --parse [--force] [--rust [<hprof-indexer>] [--report [--identical-objects]]",
      "       [--low-memory] [--no-memory-check]] <heap dump>...",
      "",
      "Builds the index files Eclipse MAT needs for each heap dump (HPROF), next to the dump, so that the MCP",
      "server opens the dump without parsing it.",
      "",
      "  --force   replace index files that already exist",
      "  --rust    (experimental) read the dump with the Rust indexer, which writes the same files faster;",
      "            dumps it does not handle go to the Java parser. Without a path, the one MAT_RUST_INDEXER",
      "            names, else the one this jar carries for the platform",
      "  --report  (experimental, with --rust) also write <dump>.report.md: what MAT's System Overview and Leak",
      "            Suspects reports tell, with duplicate strings and classes, as one Markdown file",
      "  --identical-objects  (with --report) also find the instances of a class with the same field values",
      "  --low-memory  (with --rust) index even when the memory is short of what the Rust indexer needs (about 80",
      "            bytes per object), as long as the system's free swap makes up the rest: slower. Without it, the",
      "            indexer stops once it has counted the objects, before the work, and says what is missing",
      "  --no-memory-check  (with --rust) do not check the memory and swap first",
      "",
      "Give the JVM enough heap for the dump, up to 150 bytes per object (-Xmx).");

  // MAT's SnapshotFactoryImpl.deleteIndexFiles: the files of a parse, after the prefix
  private static final Pattern INDEX_FILE = Pattern.compile("([A-Za-z0-9]{1,20}\\.)?index|threads"
      + "|inbound\\.index\\.([0-9]+\\.){1,2}log");

  private static final String NO_REPORT = "No report: the heap report is written by the Rust indexer, which does not"
      + " index this dump";

  /** The heap report the Rust indexer writes with --report, after the prefix. */
  static final String REPORT = "report.md";

  private final PrintStream out;
  private final PrintStream err;

  private ParseCommand(PrintStream out, PrintStream err) {
    this.out = out;
    this.err = err;
  }

  /** Is this the command line of a parse (rather than the MCP server)? */
  public static boolean isParse(String[] args) {
    return args != null && args.length > 0 && OPTION.equals(args[0]);
  }

  /**
   * Runs the command.
   *
   * @param args the command line, starting with {@value #OPTION}
   * @return the exit code: 0 if every dump was indexed, 1 if one failed, 2 for a usage error
   */
  public static int run(String[] args, PrintStream out, PrintStream err) {
    return new ParseCommand(out, err).run(args);
  }

  private int run(String[] args) {
    boolean force = false;
    File rust = null;
    boolean rustWanted = false;
    boolean report = false;
    boolean identical = false;
    boolean lowMemory = false;
    boolean memoryCheck = true;
    List<File> dumps = new ArrayList<>();
    for (int i = 1; i < args.length; i++) {
      String a = args[i];
      if ("--force".equals(a)) {
        force = true;
      } else if ("--rust".equals(a)) {
        rustWanted = true;
        if (i + 1 < args.length && BundledIndexer.isIndexerPath(args[i + 1])) {
          rust = new File(args[++i]).getAbsoluteFile();
          if (!rust.canExecute()) {
            err.println("cannot run the Rust indexer " + rust);
            return 2;
          }
        }
      } else if ("--report".equals(a)) {
        report = true;
      } else if ("--identical-objects".equals(a)) {
        identical = true;
      } else if ("--low-memory".equals(a)) {
        lowMemory = true;
      } else if ("--no-memory-check".equals(a)) {
        memoryCheck = false;
      } else if ("--help".equals(a) || "-h".equals(a)) {
        out.println(USAGE);
        return 0;
      } else if (a.startsWith("-") && !new File(a).exists()) {
        err.println("unknown option " + a);
        err.println(USAGE);
        return 2;
      } else {
        dumps.add(new File(a).getAbsoluteFile());
      }
    }
    if (dumps.isEmpty()) {
      err.println(USAGE);
      return 2;
    }
    if (identical && !report) {
      err.println("--identical-objects needs --report: it is a section of the heap report");
      return 2;
    }
    if (report && !rustWanted) {
      err.println("--report needs --rust: the report is written by the Rust indexer");
      return 2;
    }
    if ((lowMemory || !memoryCheck) && !rustWanted) {
      err.println((lowMemory ? "--low-memory" : "--no-memory-check") + " needs --rust: the Java parser needs its"
          + " heap (-Xmx)");
      return 2;
    }
    RustIndexer.Memory memory = new RustIndexer.Memory(lowMemory, memoryCheck);
    if (rustWanted && rust == null) {
      try {
        BundledIndexer.Found found = BundledIndexer.find();
        rust = found.file();
        out.println("Rust indexer: " + rust + " (" + found.origin() + ")");
      } catch (BundledIndexer.Missing e) {
        err.println("--rust: " + e.getMessage());
        return 2;
      }
    }
    int exit = 0;
    for (File dump : dumps) {
      try {
        parse(dump, force, rust, report, identical, memory);
      } catch (Failure e) {
        err.println("error: " + dump + ": " + e.getMessage());
        exit = 1;
      } catch (IOException | SnapshotException e) {
        err.println("error: " + dump + ": " + e.getMessage() + " (no index files were written)");
        exit = 1;
      } catch (Throwable e) {
        err.println("error: " + dump + ": " + e);
        e.printStackTrace(err);
        exit = 1;
      }
    }
    return exit;
  }

  /** A failure to report in one line. */
  private static final class Failure extends Exception {
    private static final long serialVersionUID = 1L;

    Failure(String message) {
      super(message);
    }

    Failure(String message, Throwable cause) {
      super(message, cause);
    }
  }

  /**
   * The prefix MAT gives a dump's index files: the path without the extension, and a dot. As MAT's HPROF content
   * types go, the extension of a gzipped dump is hprof.gz.
   */
  static String prefix(File dump) {
    String name = dump.getName();
    if (name.endsWith(".hprof.gz")) {
      name = name.substring(0, name.length() - "hprof.gz".length());
    }
    int p = name.lastIndexOf('.');
    name = p >= 0 ? name.substring(0, p + 1) : name + ".";
    return new File(dump.getParentFile(), name).getAbsolutePath();
  }

  /** Index files of a parse in the directory of the prefix, as MAT recognises them. */
  static List<File> indexFiles(String prefix) {
    File prefixFile = new File(prefix);
    String fragment = prefixFile.getName();
    File[] files = prefixFile.getParentFile().listFiles(f -> f.isFile() && f.getName().startsWith(fragment)
        && !f.getName().equals(fragment + "lock.index")
        && INDEX_FILE.matcher(f.getName().substring(fragment.length())).matches());
    List<File> result = new ArrayList<>();
    if (files != null) {
      result.addAll(List.of(files));
    }
    result.sort(Comparator.comparing(File::getName));
    return result;
  }

  private void parse(File dump, boolean force, File rust, boolean report, boolean identical,
      RustIndexer.Memory memory) throws Exception {
    if (!dump.isFile()) {
      throw new Failure("no such file");
    }
    if (!dump.canRead()) {
      throw new Failure("cannot read the file");
    }
    String prefix = prefix(dump);
    List<File> existing = indexFiles(prefix);
    existing.removeIf(f -> f.getName().equals(new File(prefix).getName() + "log.index"));
    if (!existing.isEmpty() && !force) {
      StringBuilder names = new StringBuilder();
      for (File f : existing) {
        names.append(names.length() == 0 ? "" : ", ").append(f.getName());
      }
      throw new Failure("index files already exist (" + names + "); MAT uses them if they are newer than the dump."
          + " Give --force to replace them");
    }
    Progress progress = new Progress(out);
    out.printf("Indexing %s (%,d bytes)%n", dump, dump.length());
    String reason = FastParser.reasonForMat(dump);
    if (report && reason != null) {
      out.println(NO_REPORT);
    }
    if (reason == null) {
      try (Lock lock = Lock.take(dump, prefix)) {
        if (rust != null) {
          try {
            inWorkDirectory(dump, prefix, progress, force,
                workPrefix -> RustIndexer.run(rust, dump, workPrefix, progress, report,
                    identical, memory));
            return;
          } catch (RustIndexer.Unsupported e) {
            out.println("Using the Java parser, because the Rust indexer does not handle the dump: " + e.getMessage());
            if (report) {
              out.println(NO_REPORT);
            }
          }
        }
        try {
          fastParse(dump, prefix, progress, force);
          return;
        } catch (HprofLayout.Unsupported | ParseFailure e) {
          reason = e.getMessage();
        }
      }
    }
    // MAT indexes one dump of a file of several, and fails unless told which
    if (reason.startsWith("the file holds ") && System.getProperty("MAT_HPROF_DUMP_NR") == null) {
      throw new Failure(reason + ": choose one with -DMAT_HPROF_DUMP_NR=#1 (or #2, ...) before -jar, and MAT's"
          + " parser indexes it");
    }
    // MAT's own parser takes its own lock
    out.println("Using MAT's own parser, because " + reason);
    matParse(dump, prefix, progress, force);
  }

  private void fastParse(File dump, String prefix, Progress progress, boolean force) throws Exception {
    inWorkDirectory(dump, prefix, progress, force, workPrefix -> {
      try {
        return new FastParser(dump, workPrefix, progress).run();
      } catch (OutOfMemoryError e) {
        throw new Failure("out of memory; give the JVM more heap with -Xmx (up to 150 bytes per object), or let the"
            + " MCP server index the dump when it opens it, which needs less heap but takes longer", e);
      }
    });
  }

  /** Writes the index files of a dump under a prefix in a work directory. */
  private interface Indexer {
    FastParser.Result index(String workPrefix) throws Exception;
  }

  /**
   * Indexes a dump in a work directory next to it, moves the files into place, the master index last, and checks
   * that MAT opens the dump from them. A failure leaves no index files behind.
   */
  private void inWorkDirectory(File dump, String prefix, Progress progress, boolean force, Indexer indexer)
      throws Exception {
    File directory = dump.getParentFile();
    String fragment = new File(prefix).getName();
    Path work = directory.toPath().resolve("." + fragment + "mat-parse.tmp");
    deleteTree(work);
    try {
      Files.createDirectory(work);
    } catch (IOException e) {
      throw new Failure("cannot create the work directory " + work + ": " + e, e);
    }
    try {
      String workPrefix = work.resolve(fragment).toString();
      FastParser.Result result;
      try {
        result = indexer.index(workPrefix);
      } catch (RuntimeException | IOException | SnapshotException e) {
        if (e instanceof ParseFailure) {
          throw e;
        }
        ParseFailure.TooLarge tooLarge = ParseFailure.tooLarge(e);
        if (tooLarge != null) {
          throw new Failure(tooLarge.getMessage() + "; MAT cannot index it either", e);
        }
        throw e;
      }
      try (Progress.Phase p = progress.phase("move the index files into place")) {
        if (force) {
          for (File f : indexFiles(prefix)) {
            Files.deleteIfExists(f.toPath());
          }
        }
        moveIntoPlace(work, directory.toPath(), fragment, dump);
      }
      try (Progress.Phase p = progress.phase("check that MAT opens the dump from the index files")) {
        checkReopen(dump, prefix);
      } catch (Exception e) {
        for (File f : indexFiles(prefix)) {
          if (!f.getName().equals(fragment + "log.index")) {
            Files.deleteIfExists(f.toPath());
          }
        }
        throw new Failure("MAT cannot open the dump from the index files written, which were deleted: " + e, e);
      }
      Path report = work.resolve(fragment + REPORT);
      if (Files.exists(report)) {
        Path target = directory.toPath().resolve(fragment + REPORT);
        Files.move(report, target, StandardCopyOption.REPLACE_EXISTING);
        out.println("Report: " + target);
      }
      out.printf(Locale.ROOT, "Indexed %s in %.1f s (peak RSS %s): %,d objects, %,d classes, %,d GC roots, "
          + "%,d bytes used heap; %,d unreachable objects (%,d bytes) removed%n", dump, progress.elapsedSeconds(),
          Progress.peakRss(), result.objects, result.classes, result.gcRoots, result.usedHeap, result.removed,
          result.removedBytes);
    } finally {
      deleteTree(work);
    }
  }

  /** Moves the files of the work directory next to the dump, the master index last. */
  private static void moveIntoPlace(Path work, Path directory, String fragment, File dump) throws IOException {
    List<Path> files = new ArrayList<>();
    try (Stream<Path> s = Files.list(work)) {
      s.filter(p -> {
        String name = p.getFileName().toString();
        return name.startsWith(fragment) && INDEX_FILE.matcher(name.substring(fragment.length())).matches()
            && !name.equals(fragment + "lock.index") && !name.equals(fragment + "log.index");
      }).forEach(files::add);
    }
    Path master = work.resolve(fragment + "index");
    if (!files.remove(master)) {
      throw new IOException("the master index was not written");
    }
    files.sort(Comparator.naturalOrder());
    files.add(master);
    List<Path> done = new ArrayList<>();
    try {
      for (Path f : files) {
        Path target = directory.resolve(f.getFileName());
        Files.move(f, target, StandardCopyOption.ATOMIC_MOVE);
        done.add(target);
      }
      // MAT reparses a dump newer than its index
      Path index = directory.resolve(fragment + "index");
      FileTime dumpTime = Files.getLastModifiedTime(dump.toPath());
      if (Files.getLastModifiedTime(index).compareTo(dumpTime) < 0) {
        Files.setLastModifiedTime(index, dumpTime);
      }
    } catch (IOException | RuntimeException e) {
      for (Path f : done) {
        Files.deleteIfExists(f);
      }
      throw e;
    }
  }

  /** Opens the dump's index files as MAT's {@code SnapshotFactory} does when they exist, then closes them. */
  private static void checkReopen(File dump, String prefix) throws Exception {
    Class<?> impl = ClassImpl.class.getClassLoader().loadClass("org.eclipse.mat.parser.internal.SnapshotImpl");
    Object snapshot;
    try {
      snapshot = impl.getMethod("readFromFile", File.class, String.class, IProgressListener.class)
          .invoke(null, dump, prefix, new org.eclipse.mat.util.VoidProgressListener());
    } catch (java.lang.reflect.InvocationTargetException e) {
      throw e.getCause() instanceof Exception ? (Exception) e.getCause() : e;
    }
    ((ISnapshot) snapshot).dispose();
  }

  private void matParse(File dump, String prefix, Progress progress, boolean force) throws Exception {
    if (force) {
      for (File f : indexFiles(prefix)) {
        Files.deleteIfExists(f.toPath());
      }
    }
    ISnapshot snapshot;
    try (Progress.Phase p = progress.phase("MAT's parser")) {
      snapshot = SnapshotFactory.openSnapshot(dump, new HashMap<>(), progress);
    } catch (OutOfMemoryError e) {
      throw new Failure("out of memory in MAT's parser; give the JVM more heap with -Xmx", e);
    } catch (SnapshotException e) {
      throw new Failure("MAT's parser failed: " + e.getMessage(), e);
    }
    try {
      out.printf(Locale.ROOT, "Indexed %s with MAT's parser in %.1f s (peak RSS %s): %,d objects, %,d classes, "
          + "%,d GC roots, %,d bytes used heap%n", dump, progress.elapsedSeconds(), Progress.peakRss(),
          snapshot.getSnapshotInfo().getNumberOfObjects(), snapshot.getSnapshotInfo().getNumberOfClasses(),
          snapshot.getSnapshotInfo().getNumberOfGCRoots(), snapshot.getSnapshotInfo().getUsedHeapSize());
    } finally {
      SnapshotFactory.dispose(snapshot);
    }
  }

  private static void deleteTree(Path root) throws IOException {
    if (!Files.exists(root)) {
      return;
    }
    try (Stream<Path> s = Files.walk(root)) {
      for (Path p : (Iterable<Path>) s.sorted(Comparator.reverseOrder())::iterator) {
        Files.deleteIfExists(p);
      }
    }
  }

  /** MAT's parse lock ({@code SnapshotFactoryImpl.lockParse}), so that MAT and this never parse a dump at once. */
  private static final class Lock implements AutoCloseable {
    private static final int MESSAGE_SIZE = 1024;
    private final FileLock lock;
    private final File file;

    private Lock(FileLock lock, File file) {
      this.lock = lock;
      this.file = file;
    }

    static Lock take(File dump, String prefix) throws IOException, Failure {
      File file = new File(prefix + "lock.index");
      FileChannel channel = FileChannel.open(file.toPath(), StandardOpenOption.CREATE, StandardOpenOption.WRITE,
          StandardOpenOption.READ);
      FileLock lock;
      try {
        lock = channel.tryLock(MESSAGE_SIZE, Long.MAX_VALUE - MESSAGE_SIZE, false);
      } catch (OverlappingFileLockException e) {
        lock = null;
      }
      if (lock == null) {
        ByteBuffer buffer = ByteBuffer.allocate(MESSAGE_SIZE);
        channel.read(buffer);
        channel.close();
        buffer.flip();
        throw new Failure("another process is parsing the dump (" + file + ": "
            + StandardCharsets.UTF_8.decode(buffer).toString().trim() + ")");
      }
      String message = "Heap dump " + dump + " is being parsed by mat-calcite-mcp --parse, user "
          + System.getProperty("user.name") + ", since " + new java.util.Date();
      channel.write(ByteBuffer.wrap(message.getBytes(StandardCharsets.UTF_8)));
      channel.force(true);
      return new Lock(lock, file);
    }

    @Override
    public void close() throws IOException {
      try {
        lock.release();
      } finally {
        lock.acquiredBy().close();
        Files.deleteIfExists(file.toPath());
      }
    }
  }
}
