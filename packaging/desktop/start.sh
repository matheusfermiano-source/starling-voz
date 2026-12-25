#!/usr/bin/env bash
# Starts Starling Voz. The first start prepares the game's files from your own Minecraft: Java Edition 26.3.
# MINECRAFT_DIR names its folder when it is in none of the usual places.
set -eu
cd "$(dirname "$(readlink -f "$0")")"
version=26.3

prepare() {
  local data=${XDG_DATA_HOME:-$HOME/.local/share} dir jar url found=
  for dir in "${MINECRAFT_DIR:-}" "$data/sunrise-launcher/linked-minecraft" "$data/horizon-launcher/linked-minecraft" "$HOME/.minecraft"; do
    [ -n "$dir" ] && [ -f "$dir/versions/$version/$version.json" ] || continue
    jar=$(ls "$dir/../server-jars/$version.jar" "$PWD/server-$version.jar" 2>/dev/null | head -1 || true)
    if [ -z "$jar" ]; then
      url=$(grep -oE 'https://[a-z.-]+\.mojang\.com/[^"]+/server\.jar' "$dir/versions/$version/$version.json" | head -1)
      echo "Downloading Minecraft's server.jar from Mojang..."
      curl -fL --proto '=https' -o "server-$version.jar" "$url"
      jar=$PWD/server-$version.jar
    fi
    # A launcher may have rewritten its copy, which is then refused: the next one is tried.
    ./sunrise-prepare --prepare --complete --minecraft-dir "$dir" --server-jar "$jar" && return
    found=1
  done
  if [ -d "$data/PrismLauncher/libraries/com/mojang/minecraft/$version" ]; then
    ./sunrise-prepare --prepare --complete --prism-dir "$data/PrismLauncher" && return
    found=1
  fi
  [ -z "$found" ] || exit 1
  echo "Minecraft: Java Edition $version was not found. Play it once in the official launcher, or set MINECRAFT_DIR."
  echo "O Minecraft: Java Edition $version não foi encontrado. Abra-o uma vez no launcher oficial ou defina MINECRAFT_DIR."
  exit 1
}

./sunrise-prepare --check >/dev/null 2>&1 || prepare
mkdir -p game
exec ./starling-voz --game-dir "$PWD/game" --home "$PWD/game" "$@"
