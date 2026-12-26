FROM rust:1.88-bookworm AS builder
WORKDIR /app
COPY Cargo.toml ./
COPY src ./src
COPY static ./static
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
RUN mkdir -p /data
COPY --from=builder /app/target/release/pulsecheck /usr/local/bin/pulsecheck
COPY --from=builder /app/static ./static
ENV DATABASE_URL=sqlite:///data/pulsecheck.db
ENV PORT=10000
EXPOSE 10000
CMD ["pulsecheck"]
