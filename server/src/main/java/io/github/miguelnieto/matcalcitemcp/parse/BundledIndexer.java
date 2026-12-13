package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.AccessDeniedException;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.nio.file.attribute.PosixFilePermissions;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HexFormat;
import java.util.Locale;

/**
 * The Rust indexer that {@code --rust} runs when it is given no path: the one {@code MAT_RUST_INDEXER} names, else the
 * one this jar carries for the platform, as {@code hprof-indexer/<platform>/hprof-indexer[.exe]}. A program cannot run
 * from inside a jar, so that one is copied to a cache folder of the user's, under a name made of its SHA-256: a new
 * build gets a new copy, and a copy that does not match is written again.
 */
final class BundledIndexer {
  /** The environment variable naming an indexer to run for --rust without a path, as the container image sets it. */
  static final String ENV = "MAT_RUST_INDEXER";

  /** A system property naming the cache folder to use instead of the user's. */
  static final String CACHE_PROPERTY = "mat-calcite-mcp.cache";

  /** Where the jar carries the indexers. */
  static final String RESOURCES = "hprof-indexer";

  /** The indexer found, and where it comes from, for the command to say. */
  record Found(File file, String origin) {
  }

  /** Why there is no indexer to run. */
  static final class Missing extends Exception {
    private static final long serialVersionUID = 1L;

    Missing(String message) {
      super(message);
    }
  }

  private BundledIndexer() {
  }

  static Found find() throws Missing {
    String env = System.getenv(ENV);
    if (env != null && !env.isBlank()) {
      File file = new File(env).getAbsoluteFile();
      if (!file.canExecute()) {
        throw new Missing(ENV + " names " + file + ", which cannot be run");
      }
      return new Found(file, ENV);
    }
    String platform = platform();
    String name = executableName();
    String resource = "/" + RESOURCES + "/" + platform + "/" + name;
    byte[] bytes;
    try (InputStream in = BundledIndexer.class.getResourceAsStream(resource)) {
      if (in == null) {
        throw new Missing("this jar has no Rust indexer for " + platform + "; build one from indexer-rs/ and give its"
            + " path: --rust <hprof-indexer>");
      }
      bytes = in.readAllBytes();
    } catch (IOException e) {
      throw new Missing("cannot read the Rust indexer of the jar: " + e.getMessage());
    }
    Path dir = cacheDirectory().resolve(RESOURCES + "-" + sha256(bytes).substring(0, 16));
    Path file = dir.resolve(name);
    try {
      extract(bytes, dir, file);
    } catch (IOException e) {
      throw new Missing("cannot copy the jar's Rust indexer to " + file + " (" + e + "); give " + ENV
          + " or --rust <hprof-indexer> instead");
    }
    return new Found(file.toFile(), "bundled for " + platform);
  }

  /** The platform as the jar names its folders: linux, macos or windows, then x86_64 or aarch64. */
  static String platform() {
    String os = System.getProperty("os.name", "").toLowerCase(Locale.ROOT);
    String arch = System.getProperty("os.arch", "").toLowerCase(Locale.ROOT);
    String o = os.startsWith("windows") ? "windows" : os.startsWith("mac") ? "macos" : os.startsWith("linux") ? "linux"
        : os.replaceAll("[^a-z0-9]", "");
    String a = arch.equals("amd64") || arch.equals("x86_64") ? "x86_64"
        : arch.equals("aarch64") || arch.equals("arm64") ? "aarch64" : arch;
    return o + "-" + a;
  }

  static String executableName() {
    return platform().startsWith("windows-") ? "hprof-indexer.exe" : "hprof-indexer";
  }

  /** The cache folder: the system property's, else the user's: LOCALAPPDATA on Windows, ~/Library/Caches on macOS, XDG_CACHE_HOME or ~/.cache. */
  static Path cacheDirectory() {
    // for the tests, which must not write to the user's own cache
    String override = System.getProperty(CACHE_PROPERTY);
    if (override != null) {
      return Path.of(override);
    }
    String home = System.getProperty("user.home");
    String platform = platform();
    Path base;
    if (platform.startsWith("windows-") && System.getenv("LOCALAPPDATA") != null) {
      base = Path.of(System.getenv("LOCALAPPDATA"));
    } else if (platform.startsWith("macos-")) {
      base = Path.of(home, "Library", "Caches");
    } else if (System.getenv("XDG_CACHE_HOME") != null && !System.getenv("XDG_CACHE_HOME").isBlank()) {
      base = Path.of(System.getenv("XDG_CACHE_HOME"));
    } else {
      base = Path.of(home, ".cache");
    }
    return base.resolve("mat-calcite-mcp");
  }

  /** Writes the program to file, unless the file there already holds it, through a temporary file and a move. */
  private static void extract(byte[] bytes, Path dir, Path file) throws IOException {
    if (Files.isRegularFile(file) && Files.size(file) == bytes.length
        && sha256(Files.readAllBytes(file)).equals(sha256(bytes)) && file.toFile().canExecute()) {
      return;
    }
    createPrivate(dir.getParent());
    createPrivate(dir);
    Path temp = Files.createTempFile(dir, "." + file.getFileName() + ".", ".tmp");
    try {
      Files.write(temp, bytes);
      if (!temp.toFile().setExecutable(true, true)) {
        throw new AccessDeniedException(temp.toString(), null, "cannot make it executable");
      }
      try {
        Files.move(temp, file, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
      } catch (FileAlreadyExistsException | AccessDeniedException e) {
        // Windows: another process is running the copy already there, which then is the same program
        if (!Files.isRegularFile(file) || !sha256(Files.readAllBytes(file)).equals(sha256(bytes))) {
          throw e;
        }
      }
    } finally {
      Files.deleteIfExists(temp);
    }
  }

  /** Creates a folder only its owner can read and write, where the file system has POSIX permissions. */
  private static void createPrivate(Path dir) throws IOException {
    if (Files.isDirectory(dir)) {
      return;
    }
    try {
      Files.createDirectories(dir, PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwx------")));
    } catch (UnsupportedOperationException e) {
      Files.createDirectories(dir);
    }
  }

  private static String sha256(byte[] bytes) {
    try {
      return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes));
    } catch (NoSuchAlgorithmException e) {
      throw new IllegalStateException(e);
    }
  }

  /**
   * Whether an argument after --rust is the indexer to run rather than a heap dump: an existing file that does not
   * start as an HPROF file ("JAVA PROFILE") or a gzipped one does.
   */
  static boolean isIndexerPath(String arg) {
    if (arg.startsWith("-")) {
      return false;
    }
    File f = new File(arg);
    if (!f.isFile()) {
      return false;
    }
    byte[] head = new byte[4];
    try (InputStream in = Files.newInputStream(f.toPath())) {
      int n = in.readNBytes(head, 0, 4);
      if (n >= 2 && (head[0] & 0xff) == 0x1f && (head[1] & 0xff) == 0x8b) {
        return false;
      }
      return !(n == 4 && head[0] == 'J' && head[1] == 'A' && head[2] == 'V' && head[3] == 'A');
    } catch (IOException e) {
      return false;
    }
  }
}
