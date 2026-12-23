# SPDX-License-Identifier: AGPL-3.0-only
# Builds the web interface and the program, and puts nothing else in the image.
#   podman build -t lynerrum .
#   docker build -f Containerfile -t lynerrum .

FROM docker.io/library/node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6 AS web
WORKDIR /src
COPY . .
# No package may run a script of its own while it is installed.
RUN mkdir -p /out/web && if [ -f web/package.json ]; then \
        npm --prefix web ci --ignore-scripts --no-audit --no-fund && \
        npm --prefix web run build && \
        cp -R web/dist/. /out/web/; \
    fi && if [ -f elements/package.json ]; then \
        npm --prefix elements ci --ignore-scripts --no-audit --no-fund && \
        npm --prefix elements run build && \
        install -D -m 0644 elements/dist/lynerrum-elements.js /out/web/elements/lynerrum-elements.js; \
    fi

# Debian 12 has an older C library, so the program also runs on servers that are
# not brand new.
FROM docker.io/library/rust:1.94-bookworm@sha256:6ae102bdbf528294bc79ad6e1fae682f6f7c2a6e6621506ba959f9685b308a55 AS program
WORKDIR /src
# The image has the right compiler. Without this, rustup would fetch it again,
# because rust-toolchain.toml calls it "1.94" and the image "1.94.1".
ENV RUSTUP_TOOLCHAIN=1.94.1 CARGO_INCREMENTAL=0
ARG JOBS=default
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates crates
RUN cargo build --release --locked --jobs "$JOBS" -p lynerrum && \
    install -D -m 0755 target/release/lynerrum /out/bin/lynerrum && \
    cargo clean

# What a release archive contains: docker build --target files --output files .
FROM scratch AS files
COPY --from=program /out/bin /bin
COPY --from=web /out/web /web

# A C library, certificates and time zones. No shell, no package manager.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
LABEL org.opencontainers.image.source="https://github.com/Jaycubic/lynerrum" \
      org.opencontainers.image.description="A multi-tenant commerce engine" \
      org.opencontainers.image.licenses="AGPL-3.0-only"
COPY --from=files /bin/lynerrum /usr/local/bin/lynerrum
COPY --from=files /web /usr/share/lynerrum/web
USER 65532:65532
EXPOSE 7400
ENTRYPOINT ["/usr/local/bin/lynerrum"]
CMD ["serve", "--listen", "0.0.0.0:7400", "--web", "/usr/share/lynerrum/web"]
