#!/bin/bash
# Builds the app with rustc, over the libc shims of coil, fang and venom.
# This is for testing the logic on Linux; the real build is Rattle's.
# It needs checkouts of the three beside this one: ../coil, ../fang and ../venom.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-build/shim}
rm -rf "$out" && mkdir -p "$out"
../fang/shim/build.sh > /dev/null
../venom/shim/build.sh > /dev/null
cp ../coil/build/shim/libcoil.rlib ../fang/build/shim/libfang.rlib ../venom/build/shim/libvenom.rlib "$out/"
rustc --edition 2024 -C opt-level=3 -C target-cpu=native -L "$out" --extern coil="$out/libcoil.rlib" \
    --extern fang="$out/libfang.rlib" --extern venom="$out/libvenom.rlib" src/main.rs -o "$out/todo"
echo "$out/todo"
