# The GWA desk image: gwad and the built desk on a distroless, non-root base.
#
#   docker build -f deploy/Dockerfile -t imsys-gwad .
#
# The desk binds loopback only: run it beside its TLS proxy in one network
# namespace (a Kubernetes pod, or `network_mode: service:gwad` in Compose).
# The operations listener may bind 0.0.0.0 for probes and metrics.

FROM node:26-bookworm-slim AS desk
WORKDIR /src/web/desk
COPY web/desk/package.json web/desk/package-lock.json web/desk/.npmrc ./
RUN npm ci --ignore-scripts
COPY schemas /src/schemas
COPY web/desk ./
RUN npm run build

FROM rust:1.99-bookworm AS gwad
WORKDIR /src
COPY . .
RUN cargo build --locked --release -p gwad \
    && install -D target/release/gwad /out/gwad

FROM gcr.io/distroless/cc-debian12:nonroot
LABEL org.opencontainers.image.title="imsys-gwad" \
      org.opencontainers.image.description="imsys smart meter gateway administration desk" \
      org.opencontainers.image.source="https://github.com/hupe1980/imsys" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
COPY --from=gwad /out/gwad /usr/local/bin/gwad
COPY --from=desk /src/web/desk/dist /usr/share/gwad/desk
USER nonroot
EXPOSE 9464
ENTRYPOINT ["/usr/local/bin/gwad"]
CMD ["ui", "127.0.0.1:8080", "--desk", "/usr/share/gwad/desk", "--ops-listen", "0.0.0.0:9464"]
