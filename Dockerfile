# MCP server image. Released images: ghcr.io/miguelnieto/mat-calcite-mcp:<version> (amd64, arm64).
# To build one yourself, build the jar first (./gradlew :server:export), then
#   docker build -t mat-calcite-mcp .
#
# Run it with -i and no TTY: the server speaks MCP on stdin/stdout.
#   docker run -i --rm --network none --user "$(id -u):$(id -g)" -v /path/to/dumps:/dumps ghcr.io/miguelnieto/mat-calcite-mcp
# The server needs no network; the README has the locked-down variant (read-only filesystem, no capabilities...).
# Dumps are opened as /dumps/<file>.hprof. MAT writes its index files next to them, so the volume must be
# writable by the user the container runs as: 1000 by default, or the one given with --user.
#
# The image has the Rust indexer too (experimental), for --parse --rust:
#   docker run --rm --network none --user "$(id -u):$(id -g)" -v /path/to/dumps:/dumps ghcr.io/miguelnieto/mat-calcite-mcp \
#     --parse --rust --report /dumps/dump.hprof

# The Rust indexer, compiled on the build machine for the image's platform: cross-compiling to arm64 takes a minute,
# where compiling under emulation would take many. Debian 12's glibc (2.36) is older than the runtime image's.
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS indexer
ARG TARGETARCH
WORKDIR /src
RUN case "$TARGETARCH" in \
      amd64) echo x86_64-unknown-linux-gnu x86_64-linux-gnu gcc-x86-64-linux-gnu libc6-dev-amd64-cross > /target ;; \
      arm64) echo aarch64-unknown-linux-gnu aarch64-linux-gnu gcc-aarch64-linux-gnu libc6-dev-arm64-cross > /target ;; \
      *) echo "no Rust indexer for $TARGETARCH" >&2; exit 1 ;; \
    esac \
    && set -- $(cat /target) \
    && if [ "$(uname -m)-linux-gnu" != "$2" ]; then \
         apt-get update && apt-get install -y --no-install-recommends "$3" "$4" && rm -rf /var/lib/apt/lists/*; \
       fi \
    && rustup target add "$1"
COPY indexer-rs/Cargo.toml indexer-rs/Cargo.lock ./
COPY indexer-rs/src ./src
RUN set -- $(cat /target) \
    && if [ "$(uname -m)-linux-gnu" != "$2" ]; then \
         export "CARGO_TARGET_$(echo "$1" | tr a-z- A-Z_)_LINKER=$2-gcc"; \
       fi \
    && cargo build --release --locked --target "$1" \
    && cp "target/$1/release/hprof-indexer" /hprof-indexer

FROM eclipse-temurin:17-jre

# Ubuntu's security updates published since the base image was built (the base image brings Java's own)
RUN apt-get update && apt-get upgrade -y --no-install-recommends && rm -rf /var/lib/apt/lists/*

COPY server/build/distributions/executable/mat-calcite-mcp.jar /opt/mat-calcite-mcp/mat-calcite-mcp.jar
COPY --from=indexer /hprof-indexer /opt/mat-calcite-mcp/hprof-indexer
# --rust without a path runs it: the jar's own copy would have to be written to a folder it can run from
ENV MAT_RUST_INDEXER=/opt/mat-calcite-mcp/hprof-indexer

# The heap follows the container's memory limit (docker run --memory 8g ...); MAT needs about as much as the
# dump's size. JAVA_TOOL_OPTIONS can override it, e.g. -e JAVA_TOOL_OPTIONS=-Xmx4g. MAT's preferences and logs go
# to /tmp, writable by any user.
VOLUME ["/dumps"]

# Not root. 1000:1000 is the first user of most Linux systems (and the base image's "ubuntu"), so a dumps folder of
# yours is writable out of the box; --user overrides it. Nothing here needs more than that.
USER 1000:1000
ENTRYPOINT ["java", "-XX:MaxRAMPercentage=75", "-Dosgi.instance.area=/tmp/mat-calcite-mcp/workspace", "-Dosgi.configuration.area=/tmp/mat-calcite-mcp/configuration", "-jar", "/opt/mat-calcite-mcp/mat-calcite-mcp.jar"]
