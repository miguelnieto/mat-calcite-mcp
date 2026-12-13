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
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Stream;

/** {@code --skill} and {@code --install-skill}: the jar carries the repository's skill, with its own version. */
public class SkillCommandTests {
  /** The repository's skill (test.bndrun gives the folder). */
  private static final Path SOURCE =
      Paths.get(System.getProperty("test.skills", "../skills"), "mat-heap-analysis", "SKILL.md");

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

  /** The repository's skill with the jar's x.y.z for {@code <version>}, as the printed one must be. */
  private static void assertSameSkill(String skill) throws IOException {
    String source = Files.readString(SOURCE);
    Assert.assertTrue("the skill has version placeholders", source.contains("<version>"));
    Matcher version = Pattern.compile("mat-calcite-mcp-(\\d+\\.\\d+\\.\\d+)\\.jar").matcher(skill);
    Assert.assertTrue(skill, version.find());
    Assert.assertEquals(source.replace("<version>", version.group(1)), skill);
  }

  @Test
  public void printsTheRepositorysSkillWithTheJarsVersion() throws IOException {
    Assert.assertEquals(out(err), 0, run("--skill"));
    assertSameSkill(out(out));
  }

  @Test
  public void installsTheSkillWhereClaudeCodeLooksAndReplacesAnOlderOne() throws IOException {
    Path file = directory.resolve("mat-heap-analysis").resolve("SKILL.md");
    Assert.assertEquals(out(err), 0, run("--install-skill", directory.toString()));
    Assert.assertTrue(out(out), out(out).startsWith("Installed the mat-heap-analysis skill: "));
    assertSameSkill(Files.readString(file));

    Files.writeString(file, "an older skill");
    Assert.assertEquals(out(err), 0, run("--install-skill", directory.toString()));
    Assert.assertTrue(out(out), out(out).startsWith("Replaced the mat-heap-analysis skill: "));
    assertSameSkill(Files.readString(file));
  }

  @Test
  public void refusesExtraArgumentsAndPrintsItsUsage() {
    Assert.assertEquals(2, run("--skill", "extra"));
    Assert.assertTrue(out(err), out(err).contains("unexpected argument: extra"));
    Assert.assertEquals(2, run("--install-skill", directory.toString(), "extra"));
    Assert.assertEquals(0, run("--install-skill", "--help"));
    Assert.assertTrue(out(out), out(out).startsWith("usage: java -jar mat-calcite-mcp.jar --skill"));
    Assert.assertFalse("--help installs nothing", Files.exists(directory.resolve("mat-heap-analysis")));
  }
}
