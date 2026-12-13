package io.github.miguelnieto.matcalcitemcp.parse;

import java.io.IOException;
import java.io.PrintStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Locale;

import org.eclipse.mat.util.IProgressListener;

/**
 * Reports the phases of a parse with their duration and memory use, and relays MAT's own progress messages. Also an
 * {@link IProgressListener} for MAT, printing its messages and, for long tasks, every tenth of the work done.
 */
final class Progress implements IProgressListener {
  private final PrintStream out;
  private final long start = System.nanoTime();
  private String task;
  private int totalWork;
  private long worked;
  private int lastTenth;

  Progress(PrintStream out) {
    this.out = out;
  }

  /** A phase, reported with its duration when closed. */
  final class Phase implements AutoCloseable {
    private final String name;
    private final long phaseStart = System.nanoTime();

    private Phase(String name) {
      this.name = name;
      out.println("         " + name + " ...");
      out.flush();
    }

    @Override
    public void close() {
      Runtime rt = Runtime.getRuntime();
      double heap = (rt.totalMemory() - rt.freeMemory()) / 1e9;
      out.printf(Locale.ROOT, "%7.1f s %s (Java heap in use %.1f GB, peak RSS %s)%n",
          (System.nanoTime() - phaseStart) / 1e9, name, heap, peakRss());
      out.flush();
    }
  }

  Phase phase(String name) {
    return new Phase(name);
  }

  void info(String message) {
    out.println("         " + message);
    out.flush();
  }

  double elapsedSeconds() {
    return (System.nanoTime() - start) / 1e9;
  }

  /** The process's peak resident memory, from Linux's /proc; "n/a" elsewhere. */
  static String peakRss() {
    try {
      for (String line : Files.readAllLines(Path.of("/proc/self/status"))) {
        if (line.startsWith("VmHWM:")) {
          return String.format(Locale.ROOT, "%.1f GB", Long.parseLong(line.split("\\s+")[1]) / 1e6);
        }
      }
    } catch (IOException | RuntimeException e) {
      // not Linux
    }
    return "n/a";
  }

  // ---------------------------------------------------------------- MAT's progress

  @Override
  public void beginTask(String name, int totalWork) {
    task = name;
    this.totalWork = totalWork;
    worked = 0;
    lastTenth = 0;
  }

  @Override
  public void done() {
  }

  @Override
  public boolean isCanceled() {
    return false;
  }

  @Override
  public void setCanceled(boolean value) {
  }

  @Override
  public void subTask(String name) {
  }

  @Override
  public void worked(int work) {
    worked += work;
    if (totalWork > 1000 && task != null) {
      int tenth = (int) Math.min(10, worked * 10 / totalWork);
      if (tenth > lastTenth) {
        lastTenth = tenth;
        info(task + ": " + tenth * 10 + "%");
      }
    }
  }

  @Override
  public void sendUserMessage(Severity severity, String message, Throwable exception) {
    info("MAT " + severity.name().toLowerCase(Locale.ROOT) + ": " + message
        + (exception == null ? "" : " (" + exception + ")"));
  }
}
