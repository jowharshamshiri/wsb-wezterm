#!/usr/bin/env bash
# Fails on any warning rustc or cargo gives in the workspace: every crate, with
# its tests, examples and benchmarks, for the platform it runs on. Code another
# platform alone compiles is checked there, or here with that platform's
# target: any argument goes to cargo, such as --target x86_64-pc-windows-msvc.
#
# cargo denies the warnings itself (build.warnings), so it compiles nothing
# again that a build has already compiled. A crate the workspace takes from
# crates.io is not checked.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
export CARGO_BUILD_WARNINGS=deny

failed=()
check() {
    cargo check --locked --keep-going "$@" || failed+=("$*")
}

check --workspace --all-targets "$@"
# Built in the workspace, each of these has the features the other crates
# turn on. Alone, its library has only its own, and may leave code unused.
for package in wezterm-escape-parser wezterm-cell wezterm-surface wezterm-ssh; do
    check -p "$package" "$@"
done

if [ "${#failed[@]}" -gt 0 ]; then
    printf 'check-warnings: failed: %s\n' "${failed[@]}" >&2
    exit 1
fi
printf 'check-warnings: rustc gives no warning\n'
