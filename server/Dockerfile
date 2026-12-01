FROM rust:1-slim-bookworm AS build
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml ./
COPY migrations ./migrations
COPY src ./src
COPY admin-dist ./admin-dist
COPY web-dist ./web-dist
COPY site-dist ./site-dist
COPY preview-dist ./preview-dist
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=build /app/target/release/solis-server /usr/local/bin/solis-server
ENV DATABASE_URL=sqlite:///data/solis.db?mode=rwc
ENV PORT=8787
EXPOSE 8787
CMD ["solis-server"]
