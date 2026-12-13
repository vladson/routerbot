FROM rust:bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY vendor/ vendor/
RUN cargo build --locked --release --package routerbot --no-default-features --features telegram,transmission,dlna-k8s

FROM debian:bookworm-slim
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY --from=build /src/target/release/routerbot /usr/local/bin/routerbot
COPY --from=build /src/vendor/transmission-rpc/LICENSE-MIT /usr/share/doc/routerbot/transmission-rpc.LICENSE
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/routerbot"]
