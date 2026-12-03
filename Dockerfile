# cmr worker for a shared, self-hosted server.
#
#   docker build -t cmr .
#   docker run -d --name cmr -p 37777:37777 -v cmr-data:/data \
#     -e CMR_TOKEN="$(openssl rand -hex 32)" cmr
#
# The image holds one static binary and nothing else (no shell, no package
# manager). It runs as an unprivileged user, keeps everything in the /data
# volume, and listens on all interfaces, so it refuses to start without a
# token of 16 or more characters in CMR_TOKEN. Laptops point their hooks at
# it with worker.url and worker.token_env (see README, "Self-hosting").

FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
# musl targets link statically by default: the result runs on `scratch`.
RUN cargo build --release --locked -p cmr \
 && strip target/release/cmr \
 && mkdir -p /out/usr/local/bin /out/data /out/tmp \
 && cp target/release/cmr /out/usr/local/bin/cmr \
 && chown 65532:65532 /out/data \
 && chmod 1777 /out/tmp

FROM scratch
COPY --from=build /out/ /
COPY LICENSE NOTICE /usr/share/doc/cmr/
ENV HOME=/data \
    CMR_DATA_DIR=/data \
    CMR_WORKER_BIND=0.0.0.0 \
    CMR_WORKER_PORT=37777 \
    CMR_WORKER_IDLE_EXIT_SECS=0 \
    CMR_WORKER_AUTOSTART=false \
    CMR_WORKER_TOKEN_ENV=CMR_TOKEN
USER 65532:65532
VOLUME ["/data"]
EXPOSE 37777
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s \
  CMD ["/usr/local/bin/cmr", "worker", "health"]
ENTRYPOINT ["/usr/local/bin/cmr"]
CMD ["worker", "run"]
