# claude-mem for the ACT-R comparison (run.sh). Built with the claude-mem
# checkout as the named build context `claudemem`. Network is used only while
# building (image pull, bun install); the comparison runs with --network none.
FROM oven/bun:1.4.2-debian
COPY --from=claudemem src /claude-mem-src/src
COPY --from=claudemem plugin/modes /claude-mem-src/plugin/modes
COPY --from=claudemem package.json tsconfig.json /claude-mem-src/
WORKDIR /claude-mem-src
RUN bun install --ignore-scripts 2>&1 | tail -2
COPY claude-mem-side.ts /compare/
ENV CLAUDE_MEM_MODES_DIR=/claude-mem-src/plugin/modes
WORKDIR /root
ENTRYPOINT ["bun", "/compare/claude-mem-side.ts", "/claude-mem-src"]
