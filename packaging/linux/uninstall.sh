#!/usr/bin/env sh
set -eu

data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
rm -f -- "$HOME/.local/bin/ivnc"
rm -f -- "$data_dir/applications/iVNC.desktop"
rm -f -- "$data_dir/icons/hicolor/512x512/apps/ivnc.png"
printf '%s\n' "iVNC was removed from this user account."
