# Multi-stage production Dockerfile for rust-api
FROM rust:1.86-slim-bookworm AS builder

WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*

# Cache dependencies first
COPY Cargo.toml Cargo.lock* ./
RUN mkdir -p src && echo "fn main() {}" > src/main.rs && echo "" > src/lib.rs
RUN cargo build --release || true
RUN rm -rf src

# Build actual binary
COPY migrations ./migrations
COPY src ./src
RUN cargo build --release --bin rust-api

FROM debian:bookworm-slim AS runtime
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 10001 appuser && mkdir -p /app/data && chown -R appuser:appuser /app

COPY --from=builder /app/target/release/rust-api /usr/local/bin/rust-api

USER appuser
ENV APP_HOST=0.0.0.0
ENV APP_PORT=3000
ENV DATABASE_URL=sqlite:///app/data/rust_api.db?mode=rwc
ENV RUST_LOG=rust_api=info,tower_http=info

EXPOSE 3000

HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
  CMD curl -fsS http://127.0.0.1:3000/health/live || exit 1

ENTRYPOINT ["/usr/local/bin/rust-api"]
