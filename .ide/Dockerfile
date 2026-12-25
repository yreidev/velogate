# VeloGate CNB 云原生开发镜像
# 基于 CNB 官方默认开发镜像（Debian 12 Bookworm，内置 code-server 与 openssh-server），
# 预装 Rust 工具链、aws-lc-rs/zstd 原生编译依赖、mold 链接加速器、Nginx 及 Node 22 + pnpm 10。
FROM cnbcool/default-dev-env:latest

ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8 \
    LANGUAGE=C.UTF-8 \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH="/usr/local/cargo/bin:${PATH}" \
    # 在 CNB 容器内自动启用 clang + mold 加速增量链接（不影响无 mold 的本地主机）
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold" \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"

# 1. 系统编译与联调依赖（cmake 为 aws-lc-rs 编译刚需，mold 用于极速链接，nginx/iproute2 用于本地联调）
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential \
    ca-certificates \
    clang \
    cmake \
    curl \
    gnupg \
    iproute2 \
    jq \
    lld \
    mold \
    nginx \
    pkg-config \
    sqlite3 \
    && rm -rf /var/lib/apt/lists/*

# 2. Node.js 22 LTS + pnpm 10（用于 M2 web/ React 19 + Vite 6 + Tailwind v4）
RUN curl -fsSL https://deb.nodesource.com/setup_22.x | bash - \
    && apt-get install -y --no-install-recommends nodejs \
    && npm install -g pnpm@10 \
    && rm -rf /var/lib/apt/lists/*

# 3. Rust 工具链（stable >= 1.95 + rustfmt + clippy）与预编译 cargo-nextest
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --no-modify-path --default-toolchain stable --profile minimal --component rustfmt,clippy \
    && mkdir -p /usr/local/cargo/registry /usr/local/cargo/git \
    && ARCH="$(uname -m)" \
    && case "${ARCH}" in \
         x86_64)  NEXTEST_URL="https://get.nexte.st/latest/linux" ;; \
         aarch64) NEXTEST_URL="https://get.nexte.st/latest/linux-arm" ;; \
         *)       NEXTEST_URL="" ;; \
       esac \
    && if [ -n "${NEXTEST_URL}" ]; then \
         curl -LsSf "${NEXTEST_URL}" | tar zxf - -C /usr/local/cargo/bin || true; \
       fi \
    && rustc --version && cargo --version

# 4. 确保 Remote-SSH 登录 Shell（bash/zsh）同样保留 Rust 与 mold 环境变量
RUN printf '%s\n' \
      'export RUSTUP_HOME=/usr/local/rustup' \
      'export CARGO_HOME=/usr/local/cargo' \
      'export PATH="/usr/local/cargo/bin:${PATH}"' \
      'export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang' \
      'export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"' \
      'export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=clang' \
      'export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"' \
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
