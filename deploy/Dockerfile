# kc-approval-ui image. Build from the repository root:
#   docker build -f deploy/Dockerfile -t kc-approval-ui:dev .
#
# Both base images are pinned by digest (multi-arch index digests, pulled 2026-11-20). To refresh, pull the tag,
# read `docker inspect --format '{{index .RepoDigests 0}}' <image>` and replace the digest below.

# ---- build: a static musl binary (rustls only, no openssl) ----
# rust:1.99-alpine
FROM rust@sha256:44819b27be4c97b0e4d7203bd2e02c4820f97700211b6a37fb4c246a2de59383 AS build
# musl-dev is not version-pinned: Alpine's package index drops old versions, so an exact pin would break the build
# later. The compiler image itself is pinned by digest above; the resulting binary is checked by the tests, not by this pin.
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/kc-approval-ui/Cargo.toml crates/kc-approval-ui/Cargo.toml
COPY crates/kca-fake/Cargo.toml crates/kca-fake/Cargo.toml
# Dependency layer: build the dependencies against stub sources, so source-only changes reuse this layer.
RUN mkdir -p crates/kc-approval-ui/src crates/kca-fake/src \
 && echo 'fn main() {}' > crates/kc-approval-ui/src/main.rs && : > crates/kc-approval-ui/src/lib.rs \
 && echo 'fn main() {}' > crates/kca-fake/src/main.rs && : > crates/kca-fake/src/lib.rs \
 && cargo build --release --locked -p kc-approval-ui --bin kc-approval-ui
COPY crates ./crates
# The copied files can be older than the stub build's outputs, so touch them to force the real build.
# Only the kc-approval-ui binary. kca-fake is a dev-dependency (tests) and is not built or shipped.
RUN find crates -name '*.rs' -exec touch {} + \
 && cargo build --release --locked -p kc-approval-ui --bin kc-approval-ui \
 && cp target/release/kc-approval-ui /kc-approval-ui

# ---- runtime: distroless static, non-root ----
# gcr.io/distroless/static-debian12:nonroot
FROM gcr.io/distroless/static-debian12@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
COPY --from=build /kc-approval-ui /kc-approval-ui
# 65532 is distroless's "nonroot" user; the numeric id lets Kubernetes verify runAsNonRoot.
USER 65532:65532
EXPOSE 8080
# KCA_BIND defaults to 0.0.0.0:8080. Required at run time: KCA_PUBLIC_ORIGIN and KCA_COORDINATOR_ADMIN_URL.
ENTRYPOINT ["/kc-approval-ui"]
