FROM rust:slim-bookworm AS builder
WORKDIR /app
# Las consultas se verifican contra .sqlx/, así que el build no necesita ninguna base de datos.
ENV SQLX_OFFLINE=true

COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src

COPY . .
RUN touch src/main.rs && cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y ca-certificates tzdata && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/tourism_transport_rs /usr/local/bin/tourism_transport_rs

ENV PORT=8000 TZ=America/Argentina/Ushuaia
EXPOSE 8000
CMD ["tourism_transport_rs"]
