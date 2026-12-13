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
  /** The repository's skill folder (test.bndrun gives it). */
  private static final Path SOURCE = Paths.get(System.getProperty("test.skills", "../skills"), "mat-heap-analysis");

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
  private static void assertSameFile(String name, String version, String text) throws IOException {
    String source = Files.readString(SOURCE.resolve(name));
    Assert.assertTrue(name + " has version placeholders", source.contains("<version>"));
    Assert.assertEquals(name, source.replace("<version>", version), text);
  }

  @Test
  public void carriesEveryFileOfTheRepositorysSkill() throws IOException {
    try (Stream<Path> files = Files.list(SOURCE)) {
      Assert.assertEquals(SkillCommand.FILES.stream().sorted().toList(),
          files.map(p -> p.getFileName().toString()).sorted().toList());
    }
  }

  @Test
  public void printsTheRepositorysSkillWithTheJarsVersion() throws IOException {
    String version = version();
    Assert.assertEquals(out(err), 0, run("--skill"));
    assertSameFile("SKILL.md", version, out(out));
  }

  @Test
  public void installsTheSkillWhereClaudeCodeLooksAndReplacesAnOlderOne() throws IOException {
    String version = version();
    Path folder = directory.resolve("mat-heap-analysis");
    Assert.assertEquals(out(err), 0, run("--install-skill", directory.toString()));
    Assert.assertTrue(out(out), out(out).startsWith("Installed the mat-heap-analysis skill (SKILL.md, querying.md): "));
    for (String name : SkillCommand.FILES) {
      assertSameFile(name, version, Files.readString(folder.resolve(name)));
    }

    Files.writeString(folder.resolve("SKILL.md"), "an older skill");
    Files.writeString(folder.resolve("querying.md"), "an older guide");
    Assert.assertEquals(out(err), 0, run("--install-skill", directory.toString()));
    Assert.assertTrue(out(out), out(out).startsWith("Replaced the mat-heap-analysis skill "));
    for (String name : SkillCommand.FILES) {
      assertSameFile(name, version, Files.readString(folder.resolve(name)));
    }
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
