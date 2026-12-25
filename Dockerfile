# The server of a shared session list. See docs/sharing.md.
FROM rust:alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src/share.rs src/main.rs
COPY src/share/ src/share/
# Only the server and what it needs, so the image builds without the desktop.
RUN sed -n '/^\[package\]/,/^\[dependencies\]/p; /^\(anyhow\|getrandom\|httparse\|serde\|serde_json\|sha2\|signal-hook-registry\|subtle\|tempfile\) = /p' Cargo.toml > server.toml \
 && mv server.toml Cargo.toml && cargo build --release \
 && mkdir /data && chown 10001:10001 /data

FROM scratch
COPY --from=builder /build/target/release/signalmast-term /signalmast-share
COPY --from=builder --chown=10001:10001 /data /data
USER 10001:10001
ENV SIGNALMAST_BIND=0.0.0.0:8787 SIGNALMAST_CATALOG=/data/sessions.json
VOLUME /data
EXPOSE 8787
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s CMD ["/signalmast-share", "health"]
ENTRYPOINT ["/signalmast-share"]
