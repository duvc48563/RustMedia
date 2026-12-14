# Symedia (Rust) — 单容器部署，与原镜像使用同一套端口与目录约定
#
# 构建:  docker build -t symedia-rust .
# 运行:  docker run -d -p 18095:18095 -p 8095:8095 \
#          -v /你的配置:/config -v /你的日志:/logs \
#          -v /你的挂载目录:/mnt:rslave symedia-rust
#
# 原版是 nginx(8095, 前端) + python(18095, API) 两个进程；
# 这个 Rust 版本把前端静态文件直接编进同一个二进制，由一个进程同时
# 提供页面和 /api/v1，所以两个端口都指向同一个服务。

FROM rust:1-slim-bookworm AS build
WORKDIR /src

# build.rs 用 tonic-prost-build 编译 proto/clouddrive.proto，需要 protoc 与官方 .proto
RUN apt-get update && apt-get install -y --no-install-recommends \
        protobuf-compiler libprotobuf-dev \
    && rm -rf /var/lib/apt/lists/*

# 前端界面保持原样，直接打包进镜像
COPY Cargo.toml Cargo.lock build.rs ./
COPY proto ./proto
COPY src ./src
COPY vendor ./vendor
COPY public ./public
# 纯 Web 应用：不链接 GTK/WebKit，镜像更小、依赖更少
RUN cargo build --release

FROM debian:bookworm-slim
LABEL org.opencontainers.image.title="Symedia (Rust)" \
      org.opencontainers.image.description="115 网盘媒体库自动化，Rust 重写，界面与原版一致"

# 运行期依赖：证书、时区、SSH 软链接目标所需的基础工具
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates tzdata procps curl \
    && rm -rf /var/lib/apt/lists/* \
    && ln -snf /usr/share/zoneinfo/Asia/Shanghai /etc/localtime \
    && echo "Asia/Shanghai" > /etc/timezone

WORKDIR /app
COPY --from=build /src/target/release/symedia /usr/local/bin/symedia
COPY --from=build /src/public /app/public

ENV PORT=18095 \
    NGINX_PORT=8095 \
    SYMEDIA_HOME=/config \
    TZ=Asia/Shanghai \
    LANG=C.UTF-8

RUN mkdir -p /config /logs /mnt /CoverMaker \
    && chmod 0775 /config /logs /mnt /CoverMaker
VOLUME ["/config", "/logs", "/mnt"]

EXPOSE 8095 18095

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT}/api/v1/login/wallpapers" || exit 1

# --serve 表示纯服务模式：不开窗口，监听所有网卡
ENTRYPOINT ["/usr/local/bin/symedia", "--serve"]
