package io.github.miguelnieto.matcalcitemcp;

import com.github.vlsi.mat.calcite.mcp.McpServerApplication;

import com.github.vlsi.mat.calcite.mcp.QueryCommand;
import io.github.miguelnieto.matcalcitemcp.parse.ParseCommand;

import org.eclipse.core.runtime.content.IContentTypeManager;
import org.osgi.framework.BundleActivator;
import org.osgi.framework.BundleContext;
import org.osgi.framework.InvalidSyntaxException;
import org.osgi.framework.ServiceReference;
import org.osgi.util.tracker.ServiceTracker;

/**
 * Runs the MCP server on stdio once the framework is up, and exits the JVM when stdin closes. It replaces the
 * Equinox application entry point of the mat-calcite-plugin, which a MAT install started with
 * {@code -application MatCalcitePlugin.mcp}. With {@code --parse} on the command line it indexes heap dumps instead
 * ({@link ParseCommand}) and exits; likewise {@code --query} ({@link QueryCommand}), and {@code --skill},
 * {@code --install-skill} or {@code --guide} ({@link SkillCommand}).
 */
public class McpActivator implements BundleActivator {
  private static final long PLATFORM_WAIT_MILLIS = 30_000;

  private volatile McpServerApplication server;

  @Override
  public void start(BundleContext context) {
    String[] args = launcherArguments(context);
    if (SkillCommand.isSkill(args)) {
      // needs neither MAT nor the platform
      new Thread(() -> {
        int exitCode = SkillCommand.run(args, System.out, System.err);
        System.out.flush();
        System.exit(exitCode);
      }, "mat-calcite-mcp skill").start();
      return;
    }
    // Not on the framework's start thread, which must return; the server runs until stdin closes
    Thread thread = ParseCommand.isParse(args)
        ? new Thread(() -> command(context, () -> ParseCommand.run(args, System.out, System.err)), "mat-calcite-mcp parse")
        : QueryCommand.isQuery(args)
        ? new Thread(() -> command(context, () -> QueryCommand.run(args, System.out, System.err)), "mat-calcite-mcp query")
        : new Thread(() -> run(context), "MCP stdio");
    thread.start();
  }

  /** The command line, which bnd's launcher publishes as a service property; null when not started by it. */
  private static String[] launcherArguments(BundleContext context) {
    try {
      ServiceReference<?>[] refs = context.getServiceReferences((String) null, "(launcher.arguments=*)");
      if (refs != null) {
        for (ServiceReference<?> ref : refs) {
          Object args = ref.getProperty("launcher.arguments");
          if (args instanceof String[]) {
            return (String[]) args;
          }
        }
      }
    } catch (InvalidSyntaxException e) {
      throw new IllegalStateException(e);
    }
    return null;
  }

  /** MAT looks up a dump's content type to pick its parser; the manager is a DS component that registers
   * asynchronously, so a dump opened before it exists would fail. */
  private static void waitForPlatform(BundleContext context) throws InterruptedException {
    ServiceTracker<IContentTypeManager, IContentTypeManager> contentTypes =
        new ServiceTracker<>(context, IContentTypeManager.class, null);
    contentTypes.open();
    if (contentTypes.waitForService(PLATFORM_WAIT_MILLIS) == null) {
      throw new IllegalStateException("The Eclipse content type service did not start within "
          + PLATFORM_WAIT_MILLIS / 1000 + " s (is Felix SCR in the run bundles?)");
    }
  }

  /** A command line command (--parse, --query): runs it, then exits with its code. */
  private void command(BundleContext context, java.util.function.IntSupplier command) {
    int exitCode;
    try {
      waitForPlatform(context);
      exitCode = command.getAsInt();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      exitCode = 1;
    } catch (Throwable e) {
      e.printStackTrace();
      exitCode = 1;
    }
    System.out.flush();
    System.exit(exitCode);
  }

  private void run(BundleContext context) {
    int exitCode = 0;
    try {
      waitForPlatform(context);
      server = new McpServerApplication();
      server.start(null);
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      exitCode = 1;
    } catch (Throwable e) {
      e.printStackTrace(); // stdout carries the protocol; McpServerApplication sent System.out to stderr
      exitCode = 1;
    }
    System.exit(exitCode);
  }

  @Override
  public void stop(BundleContext context) {
    McpServerApplication current = server;
    if (current != null) {
      current.stop();
    }
  }
}
