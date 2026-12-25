# VeloGate CNB 云原生开发镜像
# 基于 CNB 官方默认开发镜像（内置 code-server 与 openssh-server），
# 预装 Rust 工具链（含原生 musl 静态目标）、aws-lc-rs/zstd 原生编译依赖、musl-tools、mold 链接加速器、Nginx 及 Node 22 + pnpm 10。
FROM cnbcool/default-dev-env:latest

ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8 \
    LANGUAGE=C.UTF-8 \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH="/usr/local/cargo/bin:${PATH}" \
    # 在 CNB 容器内自动启用 clang + mold 加速 gnu 增量链接（不影响无 mold 的本地主机）
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold" \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold" \
    # 原生 musl 全静态发布构建配置（零 glibc 动态库依赖，跨 Debian/Ubuntu/CentOS/Alpine 通用）
    CC_x86_64_unknown_linux_musl=musl-gcc \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static" \
    CC_aarch64_unknown_linux_musl=musl-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static"

# 1. 系统编译与联调依赖（cmake 为 aws-lc-rs 编译刚需，musl-tools 用于全静态发布，mold 用于极速链接）
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    ca-certificates \
    clang \
    cmake \
    curl \
    file \
    gnupg \
    iproute2 \
    jq \
    lld \
    mold \
    musl-tools \
    nginx \
    pkg-config \
    sqlite3 \
    && rm -rf /var/lib/apt/lists/*

# 2. Node.js 22 LTS + pnpm 10（用于 M2 web/ React 19 + Vite 6 + Tailwind v4）
RUN curl -fsSL https://deb.nodesource.com/setup_22.x | bash - \
    && apt-get install -y --no-install-recommends nodejs \
    && npm install -g pnpm@10 \
    && rm -rf /var/lib/apt/lists/*

# 3. Rust 工具链（stable >= 1.95 + rustfmt + clippy + 原生 musl 静态目标）与预编译 cargo-nextest
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --no-modify-path --default-toolchain stable --profile minimal --component rustfmt,clippy \
    && mkdir -p /usr/local/cargo/registry /usr/local/cargo/git \
    && ARCH="$(uname -m)" \
    && case "${ARCH}" in \
         x86_64)  NEXTEST_URL="https://get.nexte.st/latest/linux"; MUSL_TARGET="x86_64-unknown-linux-musl" ;; \
         aarch64) NEXTEST_URL="https://get.nexte.st/latest/linux-arm"; MUSL_TARGET="aarch64-unknown-linux-musl" ;; \
         *)       NEXTEST_URL=""; MUSL_TARGET="" ;; \
       esac \
    && if [ -n "${MUSL_TARGET}" ]; then \
         rustup target add "${MUSL_TARGET}"; \
       fi \
    && if [ -n "${NEXTEST_URL}" ]; then \
         curl -LsSf "${NEXTEST_URL}" | tar zxf - -C /usr/local/cargo/bin || true; \
       fi \
    && rustc --version && cargo --version

# 4. 确保 Remote-SSH 登录 Shell（bash/zsh）同样保留 Rust、mold 与 musl 环境变量
RUN printf '%s\n' \
      'export RUSTUP_HOME=/usr/local/rustup' \
      'export CARGO_HOME=/usr/local/cargo' \
      'export PATH="/usr/local/cargo/bin:${PATH}"' \
      'export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang' \
      'export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"' \
      'export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=clang' \
      'export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"' \
      'export CC_x86_64_unknown_linux_musl=musl-gcc' \
      'export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc' \
      'export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static"' \
      'export CC_aarch64_unknown_linux_musl=musl-gcc' \
      'export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc' \
      'export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static"' \
      > /etc/profile.d/velogate-dev.sh \
    && chmod +x /etc/profile.d/velogate-dev.sh \
    && if [ -d /etc/zsh ]; then \
         printf '\n[ -f /etc/profile.d/velogate-dev.sh ] && source /etc/profile.d/velogate-dev.sh\n' >> /etc/zsh/zshenv; \
       fi

# 5. 预装常用 WebIDE 插件（网络抖动时不阻断镜像构建）
RUN if command -v code-server >/dev/null 2>&1; then \
      code-server --install-extension rust-lang.rust-analyzer || true; \
      code-server --install-extension tamasfe.even-better-toml || true; \
      code-server --install-extension bradlc.vscode-tailwindcss || true; \
    fi
