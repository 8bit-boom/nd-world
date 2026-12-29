# The nd-world image (the Rust gateway alone; docs/RUST_SWITCH_OFF.md): the gateway answers every route itself - no Python, no uvicorn, no second process.
# The gateway boots the database on a fresh volume (startup.rs), heals an existing one (ND_PYTHON_FREE=1) and runs the job sweeps, backups and fan
# control itself. Nothing in this build needs Python any more: the static files' thumbnails, AVIF maps, tile pyramids, minified CSS and pre-compressed
# copies are made by the Rust nd-assets program (rust/nd-gateway/src/assets.rs) in the gateway stage; the JavaScript is minified by esbuild in its own throw-away stage
# (white space and comments only). The encoders are Rust's (the pictures are equivalent, not byte-identical).
#
# RAR archives are read by the pure-Rust `rars` crate (cargo feature `rar`, owner decision OD-01; the import dialog lists .rar only in a build that has it).
#
# Served here since the first draft: an https:// Studio (rustls; the system CA store, SSL_CERT_FILE honoured), video uploads' ffmpeg conversions and
# posters, GIF / AVIF / animated pictures (ffmpeg's first frame) and PDF text (lopdf; spacing can differ from pypdf's), TZ-aware local times.
# Not served here (no Python to forward to; they answer 501 with the reason): the legacy Ollama back end's routes (a Studio key is served), FastAPI's
# /docs and /openapi.json, and the refusals of rarely used routes - see docs/FORK_STATUS.md. (The character .pdf export, the world Foundry export and
# the King in Yellow routes are served by the gateway.)
FROM mwader/static-ffmpeg:8.0.1@sha256:252705ff88532fa338e7065c21792756552f8fe7c212f84bc503d3c340689594 AS ffmpeg

# JavaScript with its white space and comments removed (nothing is renamed or rewritten, so behaviour is the same; esbuild, in this throw-away stage only). The repository
# keeps the readable files. Checked: every file passes `node --check` and the Node-run tests pass on the minified copies. About 38% smaller before compression.
FROM node:22-slim AS minify
WORKDIR /w
RUN npm install --no-audit --no-fund --prefix /opt/esb esbuild@0.25.4
COPY static/ /w/static/
RUN set -e; find /w/static -name '*.js' ! -name '*.min.js' ! -path '*/vendor/*' | while read -r f; do /opt/esb/node_modules/.bin/esbuild "$f" --minify-whitespace --allow-overwrite --outfile="$f" --log-level=error; done

# restic and rclone for the automatic backups (docs/AUTO_BACKUP.md): pinned versions from their official releases, checked against the SHA-256 in the script
FROM debian:stable-slim AS backup-tools
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates bzip2 unzip && rm -rf /var/lib/apt/lists/*
COPY docker/fetch-backup-tools.sh /fetch-backup-tools.sh
RUN sh /fetch-backup-tools.sh /out

FROM rust:1-slim AS gateway
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends gcc musl-tools && rm -rf /var/lib/apt/lists/*
ENV CC_x86_64_unknown_linux_musl=musl-gcc CC_aarch64_unknown_linux_musl=musl-gcc
RUN rustup target add "$(uname -m)-unknown-linux-musl"
COPY rust/Cargo.toml rust/Cargo.lock ./
COPY rust/nd-gateway/Cargo.toml nd-gateway/Cargo.toml
COPY rust/nd-render/Cargo.toml nd-render/Cargo.toml
COPY rust/nd-perm/Cargo.toml nd-perm/Cargo.toml
RUN mkdir -p nd-gateway/src nd-render/src nd-perm/src && echo "fn main() {}" > nd-gateway/src/main.rs && touch nd-gateway/src/lib.rs nd-render/src/lib.rs nd-perm/src/lib.rs \
    && cargo build --release --locked --target "$(uname -m)-unknown-linux-musl" -p nd-gateway --features rar; \
    rm -rf nd-gateway/src nd-render/src nd-perm/src
COPY rust/nd-gateway/src nd-gateway/src
COPY rust/nd-render/src nd-render/src
COPY rust/nd-render/data nd-render/data
COPY rust/nd-perm/src nd-perm/src
# the image-prompt guides are compiled into the gateway (world_workbench::image_guides)
COPY assets/image_prompts/ /assets/image_prompts/
# the font table is compiled into the gateway (theme::fonts)
COPY static/theme/fonts/manifest.json /static/theme/fonts/manifest.json
RUN touch nd-gateway/src/main.rs nd-gateway/src/lib.rs nd-render/src/lib.rs nd-perm/src/lib.rs \
    && cargo build --release --locked --target "$(uname -m)-unknown-linux-musl" -p nd-gateway --features rar --bins \
    && cp "target/$(uname -m)-unknown-linux-musl/release/nd-gateway" /nd-gateway \
    && cp "target/$(uname -m)-unknown-linux-musl/release/nd-assets" /nd-assets

# the build-time pictures, tile pyramids, minified CSS and compressed twins of the static files (the JavaScript arrives minified from the stage above), made by the Rust nd-assets (src/assets.rs): no Python
COPY --from=minify /w/static/ /assets/static/
COPY assets/maps/ /assets/maps/
RUN /nd-assets /assets/static /assets/maps

FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata && rm -rf /var/lib/apt/lists/*
COPY --from=ffmpeg /ffmpeg /ffprobe /usr/local/bin/
COPY --from=backup-tools /out/restic /out/rclone /usr/local/bin/
COPY --from=gateway /nd-gateway /usr/local/bin/nd-gateway
WORKDIR /app
COPY --from=gateway /assets/static ./static
COPY assets/templates ./assets/templates
COPY assets/themes ./assets/themes
COPY assets/maps ./assets/maps

ARG GIT_SHA=""
ENV ND_BUILD=${GIT_SHA} \
    ND_PYTHON_FREE=1 \
    MIMALLOC_PURGE_DELAY=0 \
    ND_MODE=rust \
    DB_PATH=/data/world.db \
    ND_STATIC_DIR=/app/static \
    ND_TEMPLATES_DIR=/app/assets/templates \
    ND_BUNDLED_MAPS_DIR=/app/assets/maps \
    ND_GATEWAY_LISTEN=0.0.0.0:8000 \
    ND_RUST_ROUTES=login,dice_roll,live,pages,writes,ai,mcp,fans,auth
VOLUME ["/data"]
EXPOSE 8000
CMD ["/usr/local/bin/nd-gateway"]
