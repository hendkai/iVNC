#!/usr/bin/env sh
set -eu

package_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
bin_dir="$HOME/.local/bin"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
applications_dir="$data_dir/applications"
icon_dir="$data_dir/icons/hicolor/512x512/apps"

mkdir -p "$bin_dir" "$applications_dir" "$icon_dir"
install -m 755 "$package_dir/ivnc" "$bin_dir/ivnc"
install -m 644 "$package_dir/ivnc-icon.png" "$icon_dir/ivnc.png"
escaped_bin=$(printf '%s' "$bin_dir/ivnc" | sed 's/[&|]/\\&/g')
sed "s|^Exec=.*|Exec=$escaped_bin|" "$package_dir/iVNC.desktop" \
    > "$applications_dir/iVNC.desktop"
chmod 644 "$applications_dir/iVNC.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$applications_dir" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$data_dir/icons/hicolor" >/dev/null 2>&1 || true
fi

printf '%s\n' "iVNC installed. Start it from the application menu or run: $bin_dir/ivnc"
