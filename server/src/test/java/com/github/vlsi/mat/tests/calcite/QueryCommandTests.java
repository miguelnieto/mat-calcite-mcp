package com.github.vlsi.mat.tests.calcite;

import com.github.vlsi.mat.calcite.mcp.QueryCommand;

import org.junit.After;
import org.junit.Assert;
import org.junit.Before;
import org.junit.Test;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.List;
import java.util.stream.Stream;

/** {@code --query}: SQL queries from the command line, one or a folder of them, to standard output or to files. */
public class QueryCommandTests {
  private Path directory;

  @Before
  public void createDirectory() throws IOException {
    directory = Files.createTempDirectory("query-command");
  }

  @After
  public void deleteDirectory() throws IOException {
    try (Stream<Path> files = Files.walk(directory)) {
      for (Path p : (Iterable<Path>) files.sorted(Comparator.reverseOrder())::iterator) {
        Files.deleteIfExists(p);
      }
    }
  }

  /** The sample dump, whose index files are in the repository's dumps folder. */
  private static String dump() {
    return new File(System.getProperty("test.dumps", "dumps"), "mvn1m_jdk18.hprof").getAbsolutePath();
  }

  private static final class Run {
    int exit;
    String out;
    String err;
  }

  private static Run query(String... args) {
    ByteArrayOutputStream out = new ByteArrayOutputStream();
    ByteArrayOutputStream err = new ByteArrayOutputStream();
    List<String> all = new ArrayList<>();
    all.add("--query");
    all.addAll(Arrays.asList(args));
    Run run = new Run();
    run.exit = QueryCommand.run(all.toArray(new String[0]), new PrintStream(out, true), new PrintStream(err, true));
    run.out = out.toString(StandardCharsets.UTF_8);
    run.err = err.toString(StandardCharsets.UTF_8);
    System.out.println(run.out);
    System.out.println(run.err);
    return run;
  }

  @Test
  public void oneQueryGivenOnTheCommandLineGoesToStandardOutput() {
    Run run = query(dump(), "-e", "select count(*) c from java.lang.String");
    Assert.assertEquals(run.err, 0, run.exit);
    Assert.assertTrue(run.out, run.out.startsWith("# Queries on mvn1m_jdk18.hprof\n"));
    Assert.assertTrue(run.out, run.out.contains("## query\n\n```sql\nselect count(*) c from java.lang.String\n```\n\n| c |\n|---|\n| "));
    Assert.assertTrue(run.out, run.out.contains("\n1 row\n"));
    Assert.assertTrue(run.err, run.err.contains("query: 1 row in "));
  }

  @Test
  public void everyQueryOfAFolderRunsInNameOrderAndAFailureDoesNotStopTheOthers() throws IOException {
    Path queries = Files.createDirectories(directory.resolve("queries"));
    Files.writeString(queries.resolve("2-maps.sql"), "-- a HashMap\nselect getAddress(this) a from java.util.HashMap limit 1;\n");
    Files.writeString(queries.resolve("1-strings.sql"), "select count(*) c from java.lang.String");
    Files.writeString(queries.resolve("3-broken.sql"), "select nope from java.lang.String");
    Files.writeString(queries.resolve("notes.txt"), "not a query");
    Run run = query(dump(), queries.toString(), "--max-rows", "5");
    Assert.assertEquals(run.err, 1, run.exit);
    int strings = run.out.indexOf("## 1-strings.sql");
    int maps = run.out.indexOf("## 2-maps.sql");
    int broken = run.out.indexOf("## 3-broken.sql");
    Assert.assertTrue(run.out, strings > 0 && maps > strings && broken > maps);
    Assert.assertFalse(run.out, run.out.contains("notes.txt"));
    Assert.assertTrue(run.out, run.out.substring(broken).contains("Error: "));
    Assert.assertTrue(run.err, run.err.contains("3-broken.sql: failed in "));
    Assert.assertTrue(run.err, run.err.contains("1 of 3 queries failed"));
  }

  @Test
  public void resultsGoToOneFilePerQueryAsMarkdownOrCsv() throws IOException {
    Path queries = Files.createDirectories(directory.resolve("queries"));
    Files.writeString(queries.resolve("strings.sql"), "select toString(this) s from java.lang.String");
    Path out = directory.resolve("results");
    Run run = query(dump(), queries.toString(), "--out", out.toString(), "--format", "csv");
    Assert.assertEquals(run.err, 0, run.exit);
    List<String> lines = Files.readAllLines(out.resolve("strings.csv"));
    Assert.assertEquals("s", lines.get(0));
    Assert.assertTrue(String.valueOf(lines.size()), lines.size() > 1000);
    Assert.assertTrue(run.err, run.err.contains("strings.sql: " + (lines.size() - 1) + " rows written to " + out.resolve("strings.csv")));

    run = query(dump(), queries.resolve("strings.sql").toString(), "--out", out.toString());
    Assert.assertEquals(run.err, 0, run.exit);
    String md = Files.readString(out.resolve("strings.md"));
    Assert.assertTrue(md, md.startsWith("| s |\n|---|\n"));
    Assert.assertTrue(run.err, run.err.contains("1000 rows (the first 1000; raise --max-rows for more)"));
    Assert.assertEquals("", run.out);
  }

  @Test
  public void usageErrors() {
    Assert.assertEquals(2, query().exit);
    Assert.assertEquals(2, query(dump()).exit);
    Assert.assertEquals(2, query(dump(), "-e", "select 1", "--format", "xml").exit);
    Run csv = query(dump(), "-e", "select 1", "--format", "csv");
    Assert.assertEquals(2, csv.exit);
    Assert.assertTrue(csv.err, csv.err.contains("--format csv writes one file per query: give --out"));
    Assert.assertEquals(1, query(directory.resolve("missing.hprof").toString(), "-e", "select 1").exit);
    Run help = query("--help");
    Assert.assertEquals(0, help.exit);
    Assert.assertTrue(help.out, help.out.startsWith("usage: java -jar mat-calcite-mcp.jar --query"));
  }
}
