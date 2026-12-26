# Stage 1: Build
FROM rust:1.100.0-slim-bookworm AS builder

# Install build dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    sqlite3 \
    libsqlite3-dev \
    build-essential \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /usr/src/app

# Build the actual source against the committed dependency graph. A dummy
# workspace can neither model all targets nor prove the shipped binary's source.
COPY . .

# Build identity is baked in at compile time by option_env! in internal/api. Without
# these args the image reports commit/built_at as "unknown" and a deployment cannot
# prove which commit it is serving. deploy-do.yml sets the same values for bare builds.
ARG CONXIAN_GIT_COMMIT=unknown
ARG CONXIAN_BUILT_AT=unknown
ARG CONXIAN_GIT_DIRTY=false
ENV CONXIAN_GIT_COMMIT=${CONXIAN_GIT_COMMIT} \
    CONXIAN_BUILT_AT=${CONXIAN_BUILT_AT} \
    CONXIAN_GIT_DIRTY=${CONXIAN_GIT_DIRTY}

# Build actual binary
RUN cargo build --release --locked --bin gateway

# Stage 2: Runtime
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y \
    libssl3 \
    sqlite3 \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /usr/app

# Copy binary from builder
COPY --from=builder /usr/src/app/target/release/gateway /usr/local/bin/conxian-gateway

# Set execution environment
ENV RUST_LOG=info
EXPOSE 3000

ENTRYPOINT ["conxian-gateway"]
