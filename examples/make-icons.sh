#!/bin/sh
# apanel draws PNG icons only. This makes PNG copies of SVG app icons in
# ~/.local/share/icons/hicolor/64x64/apps, one of the folders apanel searches.
# Run it again after installing apps. Needs rsvg-convert (package librsvg).
command -v rsvg-convert >/dev/null 2>&1 || { echo "install librsvg (rsvg-convert) first" >&2; exit 1; }

data="${XDG_DATA_HOME:-$HOME/.local/share}"
dirs="$data:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:/var/lib/flatpak/exports/share:$data/flatpak/exports/share"
out="$HOME/.local/share/icons/hicolor/64x64/apps"
mkdir -p "$out"

list=$(mktemp) && svgs=$(mktemp) || exit 1
trap 'rm -f "$list" "$svgs"' EXIT
IFS=:
for d in $dirs; do
    [ -d "$d/applications" ] && find -L "$d/applications" -name '*.desktop' -exec sed -n 's/^Icon=//p' {} + 2>/dev/null >>"$list"
    # Full-color icons only; hicolor first so an app's own icon wins.
    for t in "$d/icons/hicolor" "$d/icons" "$d/pixmaps"; do
        [ -d "$t" ] && find -L "$t" -name '*.svg' ! -path '*symbolic*' 2>/dev/null >>"$svgs"
    done
done
unset IFS

made=0
missing=0
sort -u "$list" | {
    while IFS= read -r icon; do
        case "$icon" in
            "") continue ;;
            /*.png) continue ;;
            /*.svg) src="$icon"; name=$(basename "$icon" .svg) ;;
            /*) continue ;;
            *)
                name="$icon"
                src=$(NAME="/$icon.svg" awk 'substr($0, length($0) - length(ENVIRON["NAME"]) + 1) == ENVIRON["NAME"] { print; exit }' "$svgs")
                ;;
        esac
        if [ -n "$src" ] && rsvg-convert -w 96 -h 96 -a -o "$out/$name.png" "$src" 2>/dev/null; then
            made=$((made + 1))
        else
            missing=$((missing + 1))
        fi
    done
    echo "made $made PNG icons in $out ($missing had no SVG)"
}
