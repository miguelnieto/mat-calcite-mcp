package com.github.vlsi.mat.calcite.mcp;

import com.github.vlsi.mat.calcite.CalciteDataSource;
import com.github.vlsi.mat.calcite.HeapReference;
import org.eclipse.mat.snapshot.ISnapshot;
import org.eclipse.mat.snapshot.SnapshotFactory;
import org.eclipse.mat.util.VoidProgressListener;

import java.io.BufferedWriter;
import java.io.File;
import java.io.IOException;
import java.io.PrintStream;
import java.io.StringWriter;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.sql.Connection;
import java.sql.ResultSet;
import java.sql.ResultSetMetaData;
import java.sql.Statement;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.stream.Stream;

/**
 * {@code --query}: runs SQL queries against a heap dump from the command line, without the MCP server. One query, given
 * on the command line or in a {@code .sql} file, or every {@code .sql} file of a folder, in name order. The results go
 * to standard output as Markdown (one section per query), or with {@code --out} to one file per query, Markdown or CSV.
 */
public final class QueryCommand {
  public static final String OPTION = "--query";

  private static final String USAGE = String.join(System.lineSeparator(),
      "usage: java -jar mat-calcite-mcp.jar --query <heap dump> (<query.sql> | <folder> | -e <sql>)",
      "           [--out <folder>] [--format md|csv] [--max-rows N]",
      "",
      "Runs SQL queries (the MCP server's sql_query dialect) against a heap dump, without the MCP server.",
      "",
      "  <query.sql>   one query from a file",
      "  <folder>      every .sql file of the folder, in name order, one query each",
      "  -e <sql>      one query given here",
      "  --out         write each result to <folder>/<query name>.md or .csv instead of standard output",
      "  --format      md (default): Markdown tables; csv: CSV files, which need --out",
      "  --max-rows    rows per query: default 1000 for Markdown, all for CSV",
      "",
      "A dump without index files is indexed first by MAT, which is slow on a large dump: index it once with",
      "--parse (see --parse --help). A failing query is reported and the others still run; the exit code is",
      "then 1.");

  private static final int DEFAULT_MARKDOWN_ROWS = 1000;

  private final PrintStream out;
  private final PrintStream err;

  private QueryCommand(PrintStream out, PrintStream err) {
    this.out = out;
    this.err = err;
  }

  /** Is this the command line of a query run? */
  public static boolean isQuery(String[] args) {
    return args != null && args.length > 0 && OPTION.equals(args[0]);
  }

  /**
   * Runs the command.
   *
   * @param args the command line, starting with {@value #OPTION}
   * @return 0 if every query ran, 1 if one failed or the dump could not be opened, 2 for a usage error
   */
  public static int run(String[] args, PrintStream out, PrintStream err) {
    return new QueryCommand(out, err).run(args);
  }

  /** A query and the name its result goes under. */
  private record Named(String name, String sql) {
  }

  private int run(String[] args) {
    File dump = null;
    String inline = null;
    File source = null;
    File outDir = null;
    String format = "md";
    Integer maxRows = null;
    for (int i = 1; i < args.length; i++) {
      String a = args[i];
      boolean hasValue = i + 1 < args.length;
      switch (a) {
        case "--help", "-h" -> {
          out.println(USAGE);
          return 0;
        }
        case "-e", "--out", "--format", "--max-rows" -> {
          if (!hasValue) {
            return usage(a + " needs a value");
          }
          String v = args[++i];
          switch (a) {
            case "-e" -> inline = v;
            case "--out" -> outDir = new File(v).getAbsoluteFile();
            case "--format" -> format = v.toLowerCase(Locale.ROOT);
            default -> {
              try {
                maxRows = Integer.parseInt(v);
              } catch (NumberFormatException e) {
                return usage("--max-rows needs a number: " + v);
              }
              if (maxRows < 1) {
                return usage("--max-rows must be at least 1");
              }
            }
          }
        }
        default -> {
          if (a.startsWith("-") && !new File(a).exists()) {
            return usage("unknown option " + a);
          } else if (dump == null) {
            dump = new File(a).getAbsoluteFile();
          } else if (source == null) {
            source = new File(a).getAbsoluteFile();
          } else {
            return usage("unexpected argument " + a);
          }
        }
      }
    }
    if (dump == null) {
      return usage("no heap dump given");
    }
    if ((inline == null) == (source == null)) {
      return usage("give one of: a .sql file, a folder of .sql files, or -e <sql>");
    }
    if (!format.equals("md") && !format.equals("csv")) {
      return usage("--format must be md or csv");
    }
    if (format.equals("csv") && outDir == null) {
      return usage("--format csv writes one file per query: give --out <folder>");
    }
    if (!dump.isFile()) {
      err.println("error: no such heap dump: " + dump);
      return 1;
    }
    List<Named> queries;
    try {
      queries = inline != null ? List.of(new Named("query", inline)) : queries(source);
    } catch (IOException e) {
      err.println("error: " + e.getMessage());
      return 1;
    }
    if (queries.isEmpty()) {
      err.println("error: no .sql files in " + source);
      return 1;
    }
    if (outDir != null) {
      try {
        Files.createDirectories(outDir.toPath());
      } catch (IOException e) {
        err.println("error: cannot create " + outDir + ": " + e);
        return 1;
      }
    }
    int limit = maxRows != null ? maxRows : format.equals("csv") ? Integer.MAX_VALUE : DEFAULT_MARKDOWN_ROWS;

    ISnapshot snapshot;
    long start = System.nanoTime();
    try {
      snapshot = SnapshotFactory.openSnapshot(dump, new HashMap<>(), new VoidProgressListener());
    } catch (Exception e) {
      err.println("error: cannot open " + dump + ": " + e.getMessage());
      return 1;
    }
    err.printf(Locale.ROOT, "Opened %s in %.1f s%n", dump, (System.nanoTime() - start) / 1e9);
    int failed = 0;
    try {
      if (outDir == null) {
        out.println("# Queries on " + dump.getName());
        out.println();
      }
      for (Named q : queries) {
        long t = System.nanoTime();
        String error = null;
        String summary;
        try {
          if (outDir == null) {
            StringWriter text = new StringWriter();
            summary = runQuery(snapshot, q.sql, limit, false, text);
            out.println("## " + q.name);
            out.println();
            out.println("```sql");
            out.println(q.sql.strip());
            out.println("```");
            out.println();
            out.print(text);
            out.println(summary);
            out.println();
          } else {
            File file = new File(outDir, q.name.replaceAll("\\.sql$", "") + "." + format);
            Path temp = Files.createTempFile(outDir.toPath(), "." + file.getName() + ".", ".tmp");
            try {
              try (BufferedWriter w = Files.newBufferedWriter(temp, StandardCharsets.UTF_8)) {
                summary = runQuery(snapshot, q.sql, limit, format.equals("csv"), w);
              }
              Files.move(temp, file.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
            } finally {
              Files.deleteIfExists(temp);
            }
            summary = summary + " → " + file;
          }
        } catch (Exception e) {
          failed++;
          error = e.getMessage() == null ? e.toString() : e.getMessage();
          summary = null;
          if (outDir == null) {
            out.println("## " + q.name);
            out.println();
            out.println("```sql");
            out.println(q.sql.strip());
            out.println("```");
            out.println();
            out.println("Error: " + error.replace("\n", " "));
            out.println();
          }
        }
        double seconds = (System.nanoTime() - t) / 1e9;
        if (error != null) {
          err.printf(Locale.ROOT, "%s: failed in %.1f s: %s%n", q.name, seconds, error.lines().findFirst().orElse(""));
        } else {
          err.printf(Locale.ROOT, "%s: %s in %.1f s%n", q.name, summary, seconds);
        }
      }
    } finally {
      SnapshotFactory.dispose(snapshot);
    }
    if (failed > 0) {
      err.println(failed + " of " + queries.size() + (queries.size() == 1 ? " query" : " queries") + " failed");
      return 1;
    }
    return 0;
  }

  private int usage(String message) {
    err.println(message);
    err.println(USAGE);
    return 2;
  }

  /** The query of a .sql file, or of every .sql file of a folder, in name order. */
  private static List<Named> queries(File source) throws IOException {
    List<Path> files = new ArrayList<>();
    if (source.isDirectory()) {
      try (Stream<Path> s = Files.list(source.toPath())) {
        s.filter(p -> p.getFileName().toString().toLowerCase(Locale.ROOT).endsWith(".sql") && Files.isRegularFile(p))
            .sorted()
            .forEach(files::add);
      }
    } else if (source.isFile()) {
      files.add(source.toPath());
    } else {
      throw new IOException("no such file or folder: " + source);
    }
    List<Named> result = new ArrayList<>();
    for (Path p : files) {
      result.add(new Named(p.getFileName().toString(), sql(Files.readString(p))));
    }
    return result;
  }

  /** The query of a file: without a trailing semicolon, which Calcite does not take. */
  static String sql(String text) {
    String s = text.strip();
    while (s.endsWith(";")) {
      s = s.substring(0, s.length() - 1).strip();
    }
    return s;
  }

  /** Writes the rows as a Markdown table or CSV, at most {@code limit}; returns the count of rows, as text. */
  private static String runQuery(ISnapshot snapshot, String sql, int limit, boolean csv, Writer w) throws Exception {
    try (Connection con = CalciteDataSource.getConnection(snapshot);
         Statement st = con.createStatement()) {
      if (limit < Integer.MAX_VALUE) {
        st.setMaxRows(limit + 1);
      }
      try (ResultSet rs = st.executeQuery(sql)) {
        ResultSetMetaData md = rs.getMetaData();
        int columns = md.getColumnCount();
        if (csv) {
          for (int i = 1; i <= columns; i++) {
            w.write((i > 1 ? "," : "") + AnalysisTools.csv(AnalysisTools.inert(md.getColumnLabel(i))));
          }
          w.write('\n');
        } else {
          StringBuilder header = new StringBuilder("|");
          StringBuilder separator = new StringBuilder("|");
          for (int i = 1; i <= columns; i++) {
            header.append(' ').append(McpServer.cell(md.getColumnLabel(i))).append(" |");
            separator.append("---|");
          }
          w.write(header + "\n" + separator + "\n");
        }
        long rows = 0;
        boolean more = false;
        while (rs.next()) {
          if (rows == limit) {
            more = true;
            break;
          }
          StringBuilder line = new StringBuilder(csv ? "" : "|");
          for (int i = 1; i <= columns; i++) {
            Object value = rs.getObject(i);
            if (csv) {
              String text = value == null ? "" : value instanceof Number ? value.toString()
                  : AnalysisTools.inert(value instanceof HeapReference
                      ? ((HeapReference) value).getIObject().getDisplayName() : String.valueOf(value));
              line.append(i > 1 ? "," : "").append(AnalysisTools.csv(text));
            } else {
              line.append(' ').append(McpServer.cell(value)).append(" |");
            }
          }
          w.write(line.append('\n').toString());
          rows++;
        }
        if (!csv) {
          w.write('\n');
        }
        return rows + (rows == 1 ? " row" : " rows") + (more ? " (the first " + limit + "; raise --max-rows for more)" : "");
      }
    }
  }
}
