FROM rust:1-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY app/src-tauri ./app/src-tauri
RUN cargo build --release -p kestrem-cli --bin kestrem

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl ffmpeg aria2 python3 unzip tar \
    && curl -L https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp -o /usr/local/bin/yt-dlp \
    && chmod a+rx /usr/local/bin/yt-dlp \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /src/target/release/kestrem /usr/local/bin/kestrem
VOLUME ["/downloads", "/root/.local/share/kestremdm"]
EXPOSE 9421
ENTRYPOINT ["kestrem", "--daemon", "--bind", "0.0.0.0", "--port", "9421"]
