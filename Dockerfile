# Server image with the web interface.
#
#   docker build -t agent-memory-server:<version> .
#
# Behind a proxy or with a private npm mirror, pass an .npmrc and an extra certificate authority
# as optional build secrets; neither ends up in the image:
#   --secret id=npmrc,src=$HOME/.npmrc --secret id=ca,src=<ca.crt>

FROM node:22-slim AS web
WORKDIR /web
RUN corepack enable
COPY web/package.json web/pnpm-lock.yaml ./
RUN --mount=type=secret,id=npmrc,target=/root/.npmrc,required=false \
    --mount=type=secret,id=ca,target=/run/secrets/ca,required=false \
    --mount=type=cache,target=/root/.local/share/pnpm/store \
    if [ -f /run/secrets/ca ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/ca; fi; \
    NPM_TOKEN= pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm exec ng build

# The server builds without a database thanks to the offline query data in .sqlx/.
FROM rust:1.100-slim-trixie AS build
WORKDIR /src
ENV SQLX_OFFLINE=true
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p agent-memory-server \
    && cp target/release/agent-memory-server /agent-memory-server

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 agent-memory
COPY --from=build /agent-memory-server /usr/local/bin/agent-memory-server
COPY --from=web /web/dist/agent-memory/browser /usr/share/agent-memory/web
USER agent-memory
ENV AGENT_MEMORY_BIND=0.0.0.0:7600 \
    AGENT_MEMORY_WEB_DIR=/usr/share/agent-memory/web
EXPOSE 7600
ENTRYPOINT ["agent-memory-server"]
CMD ["serve"]
