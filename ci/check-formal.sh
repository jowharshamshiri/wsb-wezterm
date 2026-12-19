#!/usr/bin/env bash
# Checks wezterm-mux-server-formal: its committed Rust is what its Lean
# generates now, with the lungo release its Cargo.toml pins as its runtime,
# and every claim is proved. lungo installs the Lean lean/lean-toolchain names
# through elan, which must be on PATH; the lungo command is installed once
# from crates.io through QuickRust into the cache and kept there.
set -euo pipefail

die() { printf 'check-formal: %s\n' "$*" >&2; exit 1; }

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
crate="$root/wezterm-mux-server-formal"

command -v elan >/dev/null 2>&1 \
    || die "the Lean of wezterm-mux-server-formal is installed through elan, which is not on PATH: https://github.com/leanprover/elan"
command -v qrust >/dev/null 2>&1 \
    || die "lungo is installed through QuickRust (qrust), which is not on PATH"

version="$(sed -n 's/^lungo = "=\([0-9][0-9.]*\)"$/\1/p' "$crate/Cargo.toml")"
[[ -n "$version" ]] || die "$crate/Cargo.toml names no exact lungo runtime (lungo = \"=<version>\")"

prefix="${XDG_CACHE_HOME:-$HOME/.cache}/wsb-wezterm/lungo-cli-$version"
if [[ ! -x "$prefix/bin/lungo" ]]; then
    printf 'check-formal: installing lungo %s from crates.io\n' "$version" >&2
    qrust install "lungo-cli@$version" --locked --root "$prefix" >&2 \
        || die "lungo-cli $version did not install from crates.io"
fi

cd "$crate"
"$prefix/bin/lungo" setup
"$prefix/bin/lungo" generate --verify \
    || die "src/generated is not what the Lean generates now: run lungo generate in $crate"
"$prefix/bin/lungo" assurance \
    || die "a claim of the Lean is not proved"
printf 'check-formal: the generated interlock is what its Lean generates, and every claim is proved\n'
