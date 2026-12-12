package io.github.miguelnieto.matcalcitemcp.parse;

/**
 * Something in the dump this parser does not handle the way MAT does, found while parsing. The command then leaves
 * the dump to MAT's own parser.
 */
class ParseFailure extends RuntimeException {
  private static final long serialVersionUID = 1L;

  ParseFailure(String message) {
    super(message);
  }

  /** A dump neither this parser nor MAT can index, so there is no point in falling back. */
  static final class TooLarge extends RuntimeException {
    private static final long serialVersionUID = 1L;

    TooLarge(String message) {
      super(message);
    }
  }

  /** The {@link TooLarge} in the causes of the exception, if any. */
  static TooLarge tooLarge(Throwable e) {
    for (Throwable t = e; t != null; t = t.getCause()) {
      if (t instanceof TooLarge) {
        return (TooLarge) t;
      }
    }
    return null;
  }
}
