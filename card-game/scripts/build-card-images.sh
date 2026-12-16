#!/usr/bin/env bash
# Regenerates assets/cards/*.png from the public-domain Vector Playing Cards
# SVGs (via github.com/hayeah/playing-cards-assets). Needs git + ImageMagick 7.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/assets/cards"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

git clone -q --depth 1 https://github.com/hayeah/playing-cards-assets.git "$tmp/repo"
mkdir -p "$out"

declare -A RANK=([ace]=A [2]=2 [3]=3 [4]=4 [5]=5 [6]=6 [7]=7 [8]=8 [9]=9 [10]=10 [jack]=J [queen]=Q [king]=K)
declare -A SUIT=([spades]=S [hearts]=H [diamonds]=D [clubs]=C)

# The SVGs already include the white rounded card face.
for rank in "${!RANK[@]}"; do
  for suit in "${!SUIT[@]}"; do
    magick -background none -density 300 "$tmp/repo/svg-cards/${rank}_of_${suit}.svg" \
      -resize 420x -depth 8 -strip -define png:compression-level=9 \
      "$out/${RANK[$rank]}${SUIT[$suit]}.png"
  done
done

cp "$tmp/repo/LICENSE" "$out/LICENSE-playing-cards-assets"
echo "Wrote $(ls "$out"/*.png | wc -l) card images to $out"
