package io.github.miguelnieto.matcalcitemcp;

import org.osgi.framework.Bundle;
import org.osgi.framework.FrameworkUtil;
import org.osgi.framework.Version;

import java.io.IOException;
import java.io.InputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * {@code --skill} and {@code --install-skill}: the Claude Code skill this jar carries ({@code skills/mat-heap-analysis}
 * of the repository as built with it: {@code SKILL.md} and the long guide it points to), printed or written where
 * Claude Code looks for skills, so that the skill matches the jar. Their {@code <version>} placeholders become the
 * jar's version, which makes their commands ready to run.
 */
public final class SkillCommand {
  public static final String PRINT = "--skill";
  public static final String INSTALL = "--install-skill";
  static final String NAME = "mat-heap-analysis";
  /** The skill's files, SKILL.md first; the tests check that they are those of the repository's folder. */
  public static final List<String> FILES = List.of("SKILL.md", "querying.md");

  private static final String USAGE = String.join(System.lineSeparator(),
      "usage: java -jar mat-calcite-mcp.jar --skill",
      "       java -jar mat-calcite-mcp.jar --install-skill [<skills folder>]",
      "",
      "The Claude Code skill for heap dump analysis with this server, as this jar's version has it.",
      "",
      "  --skill          print its SKILL.md",
      "  --install-skill  write its files (" + String.join(", ", FILES) + ") to <skills folder>/" + NAME + "/,",
      "                   replacing older ones; the folder is ~/.claude/skills by default (a project's",
      "                   .claude/skills for one project). With Docker, mount the folder:",
      "                   docker run --rm --user \"$(id -u):$(id -g)\" -v ~/.claude/skills:/skills <image> --install-skill /skills");

  private SkillCommand() {
  }

  public static boolean isSkill(String[] args) {
    return args != null && args.length > 0 && (PRINT.equals(args[0]) || INSTALL.equals(args[0]));
  }

  /** Runs the command: 0 done, 1 error, 2 usage. */
  public static int run(String[] args, PrintStream out, PrintStream err) {
    for (String a : args) {
      if ("--help".equals(a) || "-h".equals(a)) {
        out.println(USAGE);
        return 0;
      }
    }
    boolean install = INSTALL.equals(args[0]);
    if (args.length > (install ? 2 : 1)) {
      err.println("error: unexpected argument: " + args[install ? 2 : 1]);
      err.println(USAGE);
      return 2;
    }
    Map<String, String> files = new LinkedHashMap<>();
    try {
      for (String name : install ? FILES : FILES.subList(0, 1)) {
        files.put(name, file(name));
      }
    } catch (IOException e) {
      err.println("error: " + e.getMessage());
      return 1;
    }
    if (!install) {
      out.print(files.get(FILES.get(0)));
      out.flush();
      return 0;
    }
    Path folder = (args.length > 1 ? Paths.get(args[1])
        : Paths.get(System.getProperty("user.home"), ".claude", "skills")).resolve(NAME);
    boolean replaced = Files.exists(folder.resolve(FILES.get(0)));
    for (Map.Entry<String, String> f : files.entrySet()) {
      Path file = folder.resolve(f.getKey());
      try {
        Files.createDirectories(folder);
        Files.write(file, f.getValue().getBytes(StandardCharsets.UTF_8));
      } catch (IOException e) {
        err.println("error: cannot write " + file + ": " + e);
        return 1;
      }
    }
    out.println((replaced ? "Replaced " : "Installed ") + "the " + NAME + " skill (" + String.join(", ", FILES)
        + "): " + folder.toAbsolutePath());
    return 0;
  }

  /** A file of the skill, with the jar's version for {@code <version>}. */
  static String file(String name) throws IOException {
    String resource = "/skills/" + NAME + "/" + name;
    String text;
    try (InputStream in = SkillCommand.class.getResourceAsStream(resource)) {
      if (in == null) {
        throw new IOException("this jar does not carry the skill's " + resource);
      }
      text = new String(in.readAllBytes(), StandardCharsets.UTF_8);
    }
    String version = version();
    return version == null ? text : text.replace("<version>", version);
  }

  /** major.minor.micro of the bundle, as the release's jar and image are named; null outside OSGi. */
  private static String version() {
    Bundle bundle = FrameworkUtil.getBundle(SkillCommand.class);
    if (bundle == null) {
      return null;
    }
    Version v = bundle.getVersion();
    return v.getMajor() + "." + v.getMinor() + "." + v.getMicro();
  }
}
