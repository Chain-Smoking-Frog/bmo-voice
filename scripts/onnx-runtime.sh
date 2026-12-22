#!/bin/sh
# Lays the pinned ONNX runtime and its licence files into the folder named, which is replaced whole.
set -eu

destination="${1:?the folder to lay the runtime into}"
version=1.31.1
sha256=c849e36a1ef3e22d4ff217b9d1ce4a3cf5b9467b975610913ae959ad5b16bdc9
name="onnxruntime-linux-x64-$version"
cache="$HOME/.cache/bmo-voice"
archive="$cache/$name.tgz"

pinned() {
  echo "$sha256  $1" | sha256sum --check --status
}

mkdir -p "$cache"
# The download and the unpacking both happen in a folder of this run's own, so runs side by side never meet.
work="$(mktemp -d "$cache/work.XXXXXX")"
trap 'rm -rf "${work:?}"' EXIT

if ! { [ -f "$archive" ] && pinned "$archive"; }; then
  curl -fsSL -o "$work/$name.tgz" "https://github.com/microsoft/onnxruntime/releases/download/v$version/$name.tgz"
  pinned "$work/$name.tgz" || { echo "the downloaded $name.tgz is not the pinned one" >&2; exit 1; }
  mv "$work/$name.tgz" "$archive"
fi

tar -xzf "$archive" -C "$work"
rm -rf "${destination:?}"
mkdir -p "$destination"
cp "$work/$name/lib/libonnxruntime.so.$version" "$destination/libonnxruntime.so"
cp "$work/$name/LICENSE" "$work/$name/ThirdPartyNotices.txt" "$destination/"
