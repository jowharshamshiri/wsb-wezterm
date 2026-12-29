#!/usr/bin/env bash
# Builds the documentation in docs/ into a site, with the packages docs/requirements.txt pins, which
# uv (https://docs.astral.sh/uv/) installs in an environment of their own.
#
# Usage: ci/make-docs-site.sh build DIRECTORY   (which must not exist)
#        ci/make-docs-site.sh serve [ARG...]    (serve it here; ARGs are `mkdocs serve`'s)
#
# UV names the uv to run, `uv` on PATH unless set, and UV_PYTHON the Python it runs on.
set -euo pipefail

usage() { sed -n '5,8s/^# \{0,1\}//p' "$0" >&2; exit 2; }
command="${1:-}"
case "$command" in
  build) [ $# -eq 2 ] || usage
         case "$2" in /*) site="$2" ;; *) site="$PWD/$2" ;; esac
         if [ -e "$site" ]; then echo "make-docs-site: $site exists" >&2; exit 1; fi ;;
  serve) shift ;;
  *) usage ;;
esac

cd "$(dirname "$0")/.."
uv="${UV:-uv}"
command -v "$uv" >/dev/null || { echo "make-docs-site: $uv is not there: install uv" >&2; exit 1; }
with_packages() {
  NO_MKDOCS_2_WARNING=1 "$uv" run --quiet --no-project --with-requirements docs/requirements.txt "$@"
}

with_packages python ci/generate-docs.py
cp assets/icon/terminal.png docs/favicon.png
cp assets/icon/wezterm-icon.svg docs/favicon.svg
mkdir -p docs/fonts
cp assets/fonts/SymbolsNerdFontMono-Regular.ttf docs/fonts/

if [ "$command" = build ]; then
  with_packages mkdocs build --quiet --strict --site-dir "$site"
else
  with_packages mkdocs serve "$@"
fi
