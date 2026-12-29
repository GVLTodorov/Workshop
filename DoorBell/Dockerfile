# syntax=docker/dockerfile:1

FROM rust:1.101-slim-trixie AS build
WORKDIR /src

# Build the dependencies first, with an empty app, so editing source later doesn't invalidate this
# layer. rust-toolchain.toml is left out on purpose: it would make rustup download a toolchain.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && touch src/lib.rs \
    && cargo build --release --locked && rm -r src

# The release number, without the "v". The pipeline sets it, and it shows in the start message. It
# comes after the dependencies so that a new number doesn't rebuild them.
ARG VERSION=
ENV DOORBELL_VERSION=$VERSION

COPY icon.svg ./
COPY migrations/ migrations/
COPY src/ src/
# Cargo compares timestamps, and the copied files can be older than the empty app built above.
RUN touch src/main.rs src/lib.rs && cargo build --release --locked && mkdir /data

FROM gcr.io/distroless/cc-debian13:nonroot AS runtime
# Icon Dozzle shows next to the container (https://dozzle.dev/guide/app-icons).
LABEL dev.dozzle.icon="data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCA1MTIgNTEyIiByb2xlPSJpbWciIGFyaWEtbGFiZWw9IkRvb3JCZWxsIGljb24iPgogIDxkZWZzPgogICAgPGxpbmVhckdyYWRpZW50IGlkPSJiZyIgeDE9IjAlIiB5MT0iMCUiIHgyPSIxMDAlIiB5Mj0iMTAwJSI+CiAgICAgIDxzdG9wIG9mZnNldD0iMCUiIHN0b3AtY29sb3I9IiNmN2Q5YTgiLz4KICAgICAgPHN0b3Agb2Zmc2V0PSI0NSUiIHN0b3AtY29sb3I9IiNlMDhhM2MiLz4KICAgICAgPHN0b3Agb2Zmc2V0PSIxMDAlIiBzdG9wLWNvbG9yPSIjN2EzNTEyIi8+CiAgICA8L2xpbmVhckdyYWRpZW50PgogIDwvZGVmcz4KICA8cmVjdCB3aWR0aD0iNTEyIiBoZWlnaHQ9IjUxMiIgcng9IjEwNCIgZmlsbD0idXJsKCNiZykiLz4KICA8ZyBmaWxsPSIjZmZmYWYyIiBzdHJva2U9IiM2YjJkMGUiIHN0cm9rZS13aWR0aD0iNiIgc3Ryb2tlLWxpbmVqb2luPSJyb3VuZCI+CiAgICA8Y2lyY2xlIGN4PSIyNTYiIGN5PSIzNjIiIHI9IjMyIi8+CiAgICA8cGF0aCBkPSJNMjU2IDEyMGMtNjIgMC05OCA0Ni05OCAxMDZ2NzJsLTMwIDQydjE4aDI1NnYtMThsLTMwLTQydi03MmMwLTYwLTM2LTEwNi05OC0xMDZ6Ii8+CiAgICA8Y2lyY2xlIGN4PSIyNTYiIGN5PSIxMTYiIHI9IjIwIi8+CiAgPC9nPgogIDxnIGZpbGw9Im5vbmUiIHN0cm9rZT0iI2ZmZmFmMiIgc3Ryb2tlLXdpZHRoPSIxNiIgc3Ryb2tlLWxpbmVjYXA9InJvdW5kIj4KICAgIDxwYXRoIGQ9Ik0xMTIgMTY4Yy0xNiAyOC0yMCA2MC0xMiA5MiIvPgogICAgPHBhdGggZD0iTTQwMCAxNjhjMTYgMjggMjAgNjAgMTIgOTIiLz4KICA8L2c+Cjwvc3ZnPgo="

COPY --from=build /src/target/release/doorbell /usr/local/bin/doorbell
# A new named volume takes its owner from this folder.
COPY --from=build --chown=nonroot:nonroot /data /data
VOLUME /data
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/doorbell", "healthcheck"]

ENTRYPOINT ["/usr/local/bin/doorbell"]
