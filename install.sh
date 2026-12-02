#!/bin/sh
set -eu

checkout=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)

if ! cargo --version >/dev/null 2>&1; then
    printf '%s\n' 'agyswap: usable Cargo is required. Install Rust 1.89 or newer and put cargo on PATH (https://rustup.rs/).' >&2
    exit 1
fi

cargo install --locked --path "$checkout"

if ! command -v agyswap >/dev/null 2>&1; then
    printf '%s\n' 'agyswap: add the bin directory shown by Cargo above to PATH.' >&2
fi

if ! command -v "${AGY_SWAP_BIN-agy}" >/dev/null 2>&1; then
    printf '%s\n' 'agyswap: install Google Antigravity CLI and put agy on PATH (https://antigravity.google/docs/install?tab=cli).' >&2
fi
