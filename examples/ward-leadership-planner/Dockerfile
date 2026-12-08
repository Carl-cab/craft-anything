# Production image: builds the release binary, then runs it as an unprivileged user.
# `ward-planner start` prepares the database (see README, "Deploy") and serves on $PORT.
FROM rust:1.97-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY migrations migrations
COPY static static
COPY tests tests
RUN cargo build --release --locked --bin ward-planner

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --no-create-home planner
COPY --from=build /src/target/release/ward-planner /usr/local/bin/ward-planner
USER planner
WORKDIR /tmp
ENV COOKIE_SECURE=true \
    PORT=10000
EXPOSE 10000
CMD ["ward-planner", "start"]
