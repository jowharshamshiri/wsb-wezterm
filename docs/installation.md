---
hide:
  - navigation
---

# Installation

This page is about wsb-wezterm, the fork. WezTerm itself is installed as
[wezterm.org](https://wezterm.org/installation.html) says.

Every release of wsb-wezterm is at
[bahramj.com/products/wsb-wezterm](https://bahramj.com/products/wsb-wezterm/),
with what it is available for, how to install it with a package manager, and the
SHA-256 of each download. An installed release replaces itself with the newest
one when asked:

```console
$ wsb-wezterm upgrade
```

It is also built from its source, on Linux, macOS and Windows:
[Build from source](install/source.md) says how. `ci/deploy.sh` then packages
the build for the platform it runs on: a deb on Debian and Ubuntu, an rpm on
Fedora, CentOS and SUSE, an apk on Alpine, `wsb-wezterm.app` in a zip on macOS,
and a zip and an installer on Windows.

wsb-wezterm installs under its own names, beside a WezTerm that is installed:
its programs are `wsb-wezterm`, `wsb-wezterm-gui` and `wsb-wezterm-mux-server`,
and it reads its configuration from `wsb-wezterm.lua`
(see [Configuration Files](config/files.md)).
