package com.github.vlsi.mat.tests.calcite;

import io.github.miguelnieto.matcalcitemcp.SkillCommand;

import org.junit.After;
import org.junit.Assert;
import org.junit.Before;
import org.junit.Test;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Comparator;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Stream;

/** {@code --skill}, {@code --install-skill} and {@code --guide}: the jar carries the repository's skill and long guide,
 * with its own version. */
public class SkillCommandTests {
  /** The repository's skill and guide (test.bndrun gives their folders). */
  private static final Path SKILL =
      Paths.get(System.getProperty("test.skills", "../skills"), "mat-heap-analysis", "SKILL.md");
  private static final Path GUIDE = Paths.get(System.getProperty("test.docs", "../docs"), "querying.md");

  private Path directory;
  private final ByteArrayOutputStream out = new ByteArrayOutputStream();
  private final ByteArrayOutputStream err = new ByteArrayOutputStream();

  @Before
  public void createDirectory() throws IOException {
    directory = Files.createTempDirectory("skill-command");
  }

  @After
  public void deleteDirectory() throws IOException {
    try (Stream<Path> files = Files.walk(directory)) {
      for (Path p : (Iterable<Path>) files.sorted(Comparator.reverseOrder())::iterator) {
        Files.deleteIfExists(p);
      }
    }
  }

  private int run(String... args) {
    out.reset();
    err.reset();
    return SkillCommand.run(args, new PrintStream(out, true, StandardCharsets.UTF_8),
        new PrintStream(err, true, StandardCharsets.UTF_8));
  }

  private static String out(ByteArrayOutputStream s) {
    return s.toString(StandardCharsets.UTF_8);
  }

  /** The version the jar puts in for {@code <version>}, from the jar name in its SKILL.md. */
  private String version() {
    Assert.assertEquals(out(err), 0, run("--skill"));
    Matcher version = Pattern.compile("mat-calcite-mcp-(\\d+\\.\\d+\\.\\d+)\\.jar").matcher(out(out));
    Assert.assertTrue(out(out), version.find());
    return version.group(1);
  }

  /** The repository's file with the jar's x.y.z for {@code <version>}, as the jar's must be. */
  private static void assertSameFile(Path source, String version, String text) throws IOException {
    String expected = Files.readString(source);
    Assert.assertTrue(source + " has version placeholders", expected.contains("<version>"));
    Assert.assertEquals(source.toString(), expected.replace("<version>", version), text);
  }

  @Test
  public void printsTheRepositorysSkillWithTheJarsVersion() throws IOException {
    String version = version();
    Assert.assertEquals(out(err), 0, run("--skill"));
    assertSameFile(SKILL, version, out(out));
  }

  @Test
  public void printsTheRepositorysGuideWithTheJarsVersion() throws IOException {
    String version = version();
    Assert.assertEquals(out(err), 0, run("--guide"));
    assertSameFile(GUIDE, version, out(out));
  }

  @Test
  public void installsTheSkillWhereClaudeCodeLooksAndReplacesAnOlderOne() throws IOException {
    String version = version();
    Path file = directory.resolve("mat-heap-analysis").resolve("SKILL.md");
    Assert.assertEquals(out(err), 0, run("--install-skill", directory.toString()));
    Assert.assertTrue(out(out), out(out).startsWith("Installed the mat-heap-analysis skill: "));
    assertSameFile(SKILL, version, Files.readString(file));
    try (Stream<Path> files = Files.list(file.getParent())) {
      Assert.assertEquals(List.of("SKILL.md"), files.map(p -> p.getFileName().toString()).toList());
    }

    Files.writeString(file, "an older skill");
    Assert.assertEquals(out(err), 0, run("--install-skill", directory.toString()));
    Assert.assertTrue(out(out), out(out).startsWith("Replaced the mat-heap-analysis skill: "));
    assertSameFile(SKILL, version, Files.readString(file));
  }

  @Test
  public void refusesExtraArgumentsAndPrintsItsUsage() {
    Assert.assertEquals(2, run("--skill", "extra"));
    Assert.assertTrue(out(err), out(err).contains("unexpected argument: extra"));
    Assert.assertEquals(2, run("--install-skill", directory.toString(), "extra"));
    Assert.assertEquals(2, run("--guide", "extra"));
    Assert.assertEquals(0, run("--install-skill", "--help"));
    Assert.assertTrue(out(out), out(out).startsWith("usage: java -jar mat-calcite-mcp.jar --skill"));
    Assert.assertFalse("--help installs nothing", Files.exists(directory.resolve("mat-heap-analysis")));
  }
}
