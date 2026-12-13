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

/**
 * {@code --skill} and {@code --install-skill}: the Claude Code skill this jar carries
 * ({@code skills/mat-heap-analysis/SKILL.md} of the repository, as built with it), printed or written where Claude Code
 * looks for skills, so that the skill matches the jar. Its {@code <version>} placeholders become the jar's version,
 * which makes its commands ready to run.
 */
public final class SkillCommand {
  public static final String PRINT = "--skill";
  public static final String INSTALL = "--install-skill";
  static final String NAME = "mat-heap-analysis";
  static final String RESOURCE = "/skills/" + NAME + "/SKILL.md";

  private static final String USAGE = String.join(System.lineSeparator(),
      "usage: java -jar mat-calcite-mcp.jar --skill",
      "       java -jar mat-calcite-mcp.jar --install-skill [<skills folder>]",
      "",
      "The Claude Code skill for heap dump analysis with this server, as this jar's version has it.",
      "",
      "  --skill          print its SKILL.md",
      "  --install-skill  write it to <skills folder>/" + NAME + "/SKILL.md, replacing an older one;",
      "                   the folder is ~/.claude/skills by default (a project's .claude/skills for one project)");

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
    String skill;
    try {
      skill = skill();
    } catch (IOException e) {
      err.println("error: " + e.getMessage());
      return 1;
    }
    if (!install) {
      out.print(skill);
      out.flush();
      return 0;
    }
    Path folder = args.length > 1 ? Paths.get(args[1])
        : Paths.get(System.getProperty("user.home"), ".claude", "skills");
    Path file = folder.resolve(NAME).resolve("SKILL.md");
    try {
      boolean replaced = Files.exists(file);
      Files.createDirectories(file.getParent());
      Files.write(file, skill.getBytes(StandardCharsets.UTF_8));
      out.println((replaced ? "Replaced " : "Installed ") + "the " + NAME + " skill: " + file.toAbsolutePath());
      return 0;
    } catch (IOException e) {
      err.println("error: cannot write " + file + ": " + e);
      return 1;
    }
  }

  /** The skill, with the jar's version for {@code <version>}. */
  static String skill() throws IOException {
    String text;
    try (InputStream in = SkillCommand.class.getResourceAsStream(RESOURCE)) {
      if (in == null) {
        throw new IOException("this jar carries no skill (" + RESOURCE + ")");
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
