#!/usr/bin/env bash
set -euo pipefail

repository="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repository"
cargo build --release --locked
test -f THIRD_PARTY_NOTICES.md

target_triple="$(rustc -vV | sed -n 's/^host: //p')"
version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
test -n "$version"
mkdir -p dist

case "$(uname -s)" in
  Darwin)
    package_name="ivnc-${version}-macos-${target_triple}"
    case "$package_name" in ivnc-*-macos-*) ;; *) exit 1 ;; esac
    app_dir="dist/${package_name}/iVNC.app"
    rm -rf "dist/${package_name}"
    mkdir -p "${app_dir}/Contents/MacOS" "${app_dir}/Contents/Resources"
    cp target/release/ivnc "${app_dir}/Contents/MacOS/ivnc"
    chmod +x "${app_dir}/Contents/MacOS/ivnc"
    sed "s/__IVNC_VERSION__/${version}/g" packaging/macos/Info.plist > "${app_dir}/Contents/Info.plist"
    cp README.md COMPLIANCE.md RELEASE_CHECKLIST.md SECURITY.md LICENSE.md THIRD_PARTY_NOTICES.md "${app_dir}/Contents/Resources/"
    iconset="dist/${package_name}/iVNC.iconset"
    mkdir -p "$iconset"
    sips -z 16 16 assets/ivnc-icon.png --out "${iconset}/icon_16x16.png" >/dev/null
    sips -z 32 32 assets/ivnc-icon.png --out "${iconset}/icon_16x16@2x.png" >/dev/null
    sips -z 32 32 assets/ivnc-icon.png --out "${iconset}/icon_32x32.png" >/dev/null
    sips -z 64 64 assets/ivnc-icon.png --out "${iconset}/icon_32x32@2x.png" >/dev/null
    sips -z 128 128 assets/ivnc-icon.png --out "${iconset}/icon_128x128.png" >/dev/null
    sips -z 256 256 assets/ivnc-icon.png --out "${iconset}/icon_128x128@2x.png" >/dev/null
    sips -z 256 256 assets/ivnc-icon.png --out "${iconset}/icon_256x256.png" >/dev/null
    sips -z 512 512 assets/ivnc-icon.png --out "${iconset}/icon_256x256@2x.png" >/dev/null
    sips -z 512 512 assets/ivnc-icon.png --out "${iconset}/icon_512x512.png" >/dev/null
    sips -z 1024 1024 assets/ivnc-icon.png --out "${iconset}/icon_512x512@2x.png" >/dev/null
    iconutil -c icns "$iconset" -o "${app_dir}/Contents/Resources/iVNC.icns"
    rm -rf "$iconset"
    /usr/bin/codesign --force --deep --sign - "$app_dir"
    rm -f "dist/${package_name}.zip"
    ditto -c -k --sequesterRsrc --keepParent "$app_dir" "dist/${package_name}.zip"
    printf '%s\n' "dist/${package_name}.zip"
    ;;
  Linux)
    package_name="ivnc-${version}-linux-${target_triple}"
    case "$package_name" in ivnc-*-linux-*) ;; *) exit 1 ;; esac
    stage="dist/${package_name}"
    rm -rf "$stage"
    mkdir -p "$stage"
    cp target/release/ivnc README.md COMPLIANCE.md RELEASE_CHECKLIST.md SECURITY.md LICENSE.md THIRD_PARTY_NOTICES.md assets/ivnc-icon.png "$stage/"
    cp packaging/linux/iVNC.desktop packaging/linux/install.sh packaging/linux/uninstall.sh "$stage/"
    chmod +x "$stage/ivnc" "$stage/install.sh" "$stage/uninstall.sh"
    tar -C dist -czf "dist/${package_name}.tar.gz" "$package_name"
    printf '%s\n' "dist/${package_name}.tar.gz"
    ;;
  *)
    echo "Unsupported packaging host: $(uname -s)" >&2
    exit 1
    ;;
esac
