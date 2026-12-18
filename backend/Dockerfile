FROM rust:slim-bookworm AS chef
RUN apt-get update && \
    apt-get install -y pkg-config libssl-dev build-essential file && \
    rm -rf /var/lib/apt/lists/*
RUN cargo install cargo-chef
WORKDIR /usr/src/app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /usr/src/app/recipe.json recipe.json
# Build dependencies - this is the caching Docker layer!
RUN cargo chef cook --release --recipe-path recipe.json
# Build application
COPY . .
RUN cargo build --release -p api

FROM debian:bookworm-slim

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates libssl3 curl && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /usr/src/app/target/release/api /app/api

# Create a non-root user
RUN useradd -m -s /bin/bash appuser
RUN chown -R appuser:appuser /app
USER appuser

ENV SERVER_ADDR=0.0.0.0:8080
EXPOSE 8080

# BE-202: health check using curl (already installed in runtime layer).
# --fail makes curl return non-zero on HTTP error codes.
# interval: how often Docker polls (30s).
# timeout: how long one probe may take (5s).
# start-period: grace window while the app starts (10s).
# retries: consecutive failures before unhealthy (3).
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl --fail http://localhost:${SERVER_PORT:-8080}/health/ready || exit 1

CMD ["./api"]
