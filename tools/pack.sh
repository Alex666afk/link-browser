#!/bin/sh
# Turns a finished release build into the files a release needs: the installer, the same program to run without
# installing (its name decides), and the list the updater reads.
# Use: tools/pack.sh <link.exe> <folder for the result>
set -eu
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$(dirname "$0")/../Cargo.toml" | head -n 1)
name="Link-Setup-$version.exe"
mkdir -p "$2"
cp "$1" "$2/$name"
cp "$1" "$2/Link-Portable-$version.exe"
sum=$(openssl dgst -sha512 -binary "$2/$name" | openssl base64 -A)
size=$(wc -c < "$2/$name" | tr -d ' ')
cat > "$2/latest.yml" <<LIST
version: $version
files:
  - url: $name
    sha512: $sum
    size: $size
path: $name
sha512: $sum
releaseDate: '$(date -u +%Y-%m-%dT%H:%M:%S.000Z)'
LIST
echo "$2/$name ($size bytes)"
