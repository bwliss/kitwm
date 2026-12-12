#!/bin/sh
# Builds the Rust GTK no-CSD preload shim and installs it.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --manifest-path preload/kit-gtk-nocsd/Cargo.toml
cp preload/kit-gtk-nocsd/target/release/libkit_gtk_nocsd.so preload/kit-gtk-nocsd.so
echo "built preload/kit-gtk-nocsd.so"
echo "install with: sudo install -m 0755 preload/kit-gtk-nocsd.so /usr/local/lib/kit-gtk-nocsd.so"
