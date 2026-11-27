#!/bin/bash
# build-sandbox.sh — 一键构建 kervan-sandbox:latest
# 在宿主机终端执行: bash <repo>/scripts/build-sandbox.sh
#
# Integrity policy (#474): the base image is pinned by manifest digest and the
# Node.js runtime archive is verified against a pinned SHA-256 before it is
# extracted, so the image provenance is reproducible from this file alone.
# Update both pins together when bumping the runtime or base image, and
# re-verify the digest via:
#   curl -fsSI -H "Accept: application/vnd.oci.image.index.v1+json" \
#     -H "Accept: application/vnd.docker.distribution.manifest.list.v2+json" \
#     "https://registry-1.docker.io/v2/library/debian/manifests/bookworm-slim"
set -euo pipefail

BASE_IMAGE="debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc"
NODE_VERSION="24.20.0"
NODE_TARBALL="node-v${NODE_VERSION}-linux-x64.tar.xz"
# Pinned from https://nodejs.org/dist/v${NODE_VERSION}/SHASUMS256.txt
NODE_SHA256="2f2c0da162318f0de47665410c7c8c2ed3d36c8f3105de4bbc61176c70a7cbf2"

echo "========================================="
echo "  构建 kervan-sandbox:latest"
echo "========================================="

# 1. Docker daemon
echo ""
echo "[1/5] 检查 Docker..."
if ! docker info >/dev/null 2>&1; then
    echo "启动 Docker..."
    sudo systemctl start docker
    sleep 2
fi
echo "✅ Docker 正常 ($(docker version --format '{{.Server.Version}}'))"

# 2. 基础镜像（digest-pinned）
echo ""
echo "[2/5] 基础镜像（digest 锁定）..."
docker pull "$BASE_IMAGE"
echo "✅ $BASE_IMAGE 就绪"

# 3. Layer 1: 系统工具 + Python3
echo ""
echo "[3/5] Layer 1: 系统工具 + Python3 + xz..."
docker rm -f kervan-builder 2>/dev/null || true
docker run --name kervan-builder "$BASE_IMAGE" /bin/sh -c \
    'apt-get update && apt-get install -y --no-install-recommends \
     ca-certificates curl git wget xz-utils jq gawk sed findutils procps python3 python3-pip python3-venv && \
     pip3 install --no-cache-dir --break-system-packages "uv==0.13.10" && \
     rm -rf /var/lib/apt/lists/* && echo L1_OK'
docker commit kervan-builder kervan-sandbox:step1
docker rm kervan-builder
echo "✅ Layer 1 完成"

# 4. Layer 2: Node.js（校验 checksum 后再解压，绝不直接管道进 root 提取器）
echo ""
echo "[4/5] Layer 2: Node.js ${NODE_VERSION} LTS（SHA-256 校验）..."
docker rm -f kervan-builder 2>/dev/null || true
docker run --name kervan-builder kervan-sandbox:step1 /bin/sh -c "
    set -eu
    curl -fsSL https://nodejs.org/dist/v${NODE_VERSION}/${NODE_TARBALL} -o /tmp/${NODE_TARBALL}
    echo \"${NODE_SHA256}  /tmp/${NODE_TARBALL}\" | sha256sum -c -
    tar -xJ -C /usr/local --strip-components=1 -f /tmp/${NODE_TARBALL}
    rm -f /tmp/${NODE_TARBALL}
    node --version && npm --version && echo L2_OK"
docker commit kervan-builder kervan-sandbox:latest
docker rm kervan-builder
docker rmi kervan-sandbox:step1 2>/dev/null || true
echo "✅ Layer 2 完成"

# 5. 验证
echo ""
echo "[5/5] 验证..."
echo "--- node ---"
docker run --rm kervan-sandbox:latest node --version
echo "--- npm ---"
docker run --rm kervan-sandbox:latest npm --version
echo "--- python3 ---"
docker run --rm kervan-sandbox:latest python3 --version
echo "--- uv ---"
docker run --rm kervan-sandbox:latest uv --version
echo "--- git ---"
docker run --rm kervan-sandbox:latest git --version

echo ""
echo "========================================="
echo "  ✅ kervan-sandbox:latest 构建完成！"
echo "========================================="
docker images | grep kervan-sandbox
