#!/bin/sh
# Build the four relay-agent release binaries with agentVersion and
# buildPlatform injected via ldflags. Version defaults to PRO_VERSION
# in ../src/api.rs; override with VER=x.y.z. Output dir defaults to
# ./dist, override with OUT=dir. Fails if injection is missing.
set -eu
cd "$(dirname "$0")"

VER="${VER:-$(sed -n 's/^const PRO_VERSION: &str = "\([^"]*\)";/\1/p' ../src/api.rs)}"
if [ -z "$VER" ]; then
    echo "error: cannot read PRO_VERSION from ../src/api.rs; set VER=x.y.z" >&2
    exit 1
fi
OUT="${OUT:-dist}"
mkdir -p "$OUT"

build() {
    platform="$1" goos="$2" goarch="$3" out="$4"
    CGO_ENABLED=0 GOOS="$goos" GOARCH="$goarch" go build \
        -ldflags "-X main.agentVersion=$VER -X main.buildPlatform=$platform" \
        -o "$OUT/$out" .
    # Verify injection landed: both strings must be in the binary.
    if ! grep -aq "$VER" "$OUT/$out" || ! grep -aq "$platform" "$OUT/$out"; then
        echo "error: ldflags injection missing in $out (version=$VER platform=$platform)" >&2
        exit 1
    fi
    echo "built $OUT/$out (v$VER, $platform)"
}

build linux-x86_64-glibc  linux   amd64 relay-agent-linux-amd64
build windows-x86_64      windows amd64 relay-agent-windows-amd64.exe
build linux-aarch64-glibc linux   arm64 relay-agent-linux-arm64-glibc
build linux-aarch64-musl  linux   arm64 relay-agent-linux-arm64-musl
