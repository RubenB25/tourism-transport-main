dockerfile
FROM rust:slim-bookworm AS builder
WORKDIR /app
RUN apt-get update && apt-get install -y pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*

ENV DATABASE_URL="postgresql://neondb_owner:npg_KtPNZxeF1sn7@ep-raspy-brook-bornobio.c-11.us-east-2.aws.neon.tech/neondb?sslmode=require"

COPY Cargo.toml Cargo.lock* ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src

COPY . .
RUN touch src/main.rs && cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y ca-certificates libssl3 && rm -rf /var/lib/apt/lists/*
WORKDIR /app

COPY --from=builder /app/target/release/tourism_transport_rs /usr/local/bin/tourism_transport_rs
COPY --from=builder /app/migrations ./migrations

ENV PORT=8000
EXPOSE 8000
CMD ["tourism_transport_rs"]
