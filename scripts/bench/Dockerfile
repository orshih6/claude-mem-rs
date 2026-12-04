# Benchmark image: cmr and claude-mem side by side on one Linux system.
# Built by scripts/bench/run.sh, which passes the claude-mem checkout as the
# named build context `claudemem`. Network is used only while building
# (image pulls and bun install). The benchmark itself runs with --network none.

# cmr is the published release image (built on GitHub; building it here
# needs more than the 2 GB a default Docker Desktop VM has). Pinned by digest.
FROM ghcr.io/orshih6/claude-mem-rs@sha256:3653f8dca1d785c386f3f1dfe7e737c8c020dd485f9d1c1522062f0756c0028b AS cmr

FROM oven/bun:1.4.2-debian
RUN apt-get update \
 && apt-get install -y --no-install-recommends procps sqlite3 ca-certificates git \
 && rm -rf /var/lib/apt/lists/*
COPY --from=cmr /usr/local/bin/cmr /usr/local/bin/cmr
# claude-mem's plugin where Claude Code's marketplace install puts it, under
# the container's own HOME (/root). Nothing on the host is touched.
COPY --from=claudemem plugin /root/.claude/plugins/marketplaces/thedotmack/plugin
WORKDIR /root/.claude/plugins/marketplaces/thedotmack/plugin
# The same flags as claude-mem's installer (installPluginDependencies in
# src/npx-cli/install/setup-runtime.ts, default path).
RUN bun install --frozen-lockfile --ignore-scripts --filter claude-mem-plugin 2>&1 | tail -3
# The on-PATH launcher, compiled the way claude-mem's installer does it
# (src/launcher/install-launcher.ts).
RUN mkdir -p /root/.local/bin \
 && bun build --compile --no-compile-autoload-dotenv --no-compile-autoload-bunfig \
      scripts/claude-mem-launcher.cjs --outfile /root/.local/bin/claude-mem
ENV PATH=/root/.local/bin:$PATH
# claude-mem's source, only for seed-claude-mem.ts (its own SessionStore).
COPY --from=claudemem src /claude-mem-src/src
COPY --from=claudemem package.json tsconfig.json /claude-mem-src/
COPY scripts/bench/ /bench/
WORKDIR /root
ENTRYPOINT ["bash", "/bench/bench.sh"]
