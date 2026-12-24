#!/usr/bin/env bash
# musl 정적 바이너리로 .deb를 만든다.
#
#   packaging/deb/build-deb.sh [amd64|arm64|all]     (기본: all)
#
#   SKIP_BUILD=1   이미 빌드한 target/<triple>/release/otter-cli를 사용
#   OUT_DIR=<dir>  결과 디렉터리 (기본: dist)
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
out=${OUT_DIR:-$root/dist}
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")

die() {
    echo "build-deb.sh: $*" >&2
    exit 1
}

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

build() {
    local arch=$1 triple
    case $arch in
        amd64) triple=x86_64-unknown-linux-musl ;;
        arm64) triple=aarch64-unknown-linux-musl ;;
        *) die "unknown architecture '$arch' (expected amd64, arm64 or all)" ;;
    esac

    if [[ -z ${SKIP_BUILD:-} ]]; then
        # C 코드가 없어 rustup에 포함된 rust-lld만으로 어느 OS에서나 링크된다.
        (cd "$root" &&
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
            CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
            cargo build --release --locked --package otter-server --target "$triple")
    fi
    local binary=$root/target/$triple/release/otter-cli
    [[ -f $binary ]] || die "$binary not found"
    if [[ -n ${SKIP_BUILD:-} && -n $(find "$root"/crates/*/src "$root"/Cargo.* -newer "$binary") ]]; then
        echo "build-deb.sh: warning: $binary is older than the source" >&2
    fi

    local stage
    stage=$(mktemp -d)
    # shellcheck disable=SC2064  # 지금의 stage 값을 지운다.
    trap "rm -rf '$stage'" EXIT

    # umask와 무관하게 권한을 고정한다.
    chmod 755 "$stage"
    install -d -m 755 "$stage"/{DEBIAN,usr,usr/bin,usr/lib,usr/lib/udev,usr/lib/udev/rules.d} \
        "$stage"/usr/lib/{systemd,systemd/system} "$stage"/usr/{share,share/doc,share/doc/otter-cli}
    install -m 755 "$binary" "$stage/usr/bin/otter-cli"
    install -m 644 "$root/packaging/udev/70-otter-cli.rules" "$stage/usr/lib/udev/rules.d/"
    install -m 644 "$root/packaging/systemd/otter-cli@.service" "$stage/usr/lib/systemd/system/"
    install -m 644 "$root/README.md" "$stage/usr/share/doc/otter-cli/"
    install -m 644 "$root/packaging/licenses/server.txt" "$stage/usr/share/doc/otter-cli/copyright"
    install -m 755 "$root"/packaging/deb/{postinst,prerm,postrm} "$stage/DEBIAN/"

    local size
    size=$(du -sk "$stage/usr" | cut -f1)
    cat > "$stage/DEBIAN/control" <<CONTROL
Package: otter-cli
Version: $version
Architecture: $arch
Maintainer: ${DEB_MAINTAINER:-Otter CLI maintainers <noreply@localhost>}
Installed-Size: $size
Depends: login, systemd, udev
Section: admin
Priority: optional
Description: Server console on an Android tablet over a USB cable
 Plug an Android tablet into a headless server and log in on a local TTY,
 even when the network is down. Nothing runs and no port is open until a
 tablet is plugged in.
CONTROL

    mkdir -p "$out"
    local deb=$out/otter-cli_${version}_$arch.deb
    dpkg-deb --root-owner-group -Zxz --build "$stage" "$deb"
    rm -rf "$stage"
    trap - EXIT

    # 배포할 파일이 방금 빌드한 것과 같은지 꺼내어 확인한다.
    dpkg-deb --fsys-tarfile "$deb" | tar -xOf - ./usr/bin/otter-cli | cmp - "$binary" ||
        die "$deb does not contain $binary"
    echo "verified: /usr/bin/otter-cli in $(basename "$deb") is $(sha256 "$binary")"
}

[[ -n $version ]] || die "cannot read the version from Cargo.toml"
command -v dpkg-deb >/dev/null || die "dpkg-deb is required (macOS: brew install dpkg)"

target=${1:-all}
if [[ $target == all ]]; then
    build amd64
    build arm64
else
    build "$target"
fi
