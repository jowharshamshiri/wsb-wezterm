# Contributing to wsb-wezterm

Thanks for considering donating your time and energy!  I value any contribution,
even if it is just to highlight a typo.

Included here are some guidelines that can help streamline taking in your contribution.
They are just guidelines and not hard-and-fast rules. Things will probably go faster
and smoother if you have the time and energy to read and follow these suggestions.

## Contributing Documentation

There's never enough!  Pretty much anything is fair game to improve here.

### Running the doc build yourself

To check your documentation additions, you can optionally build the docs yourself and see how the changes will look on the webpage. 

To serve them up, and then automatically rebuild and refresh the docs in your browser, run:
```console
$ ci/build-docs.sh serve
```
And then click on the URL that it prints out after it has performed the first build.

It needs `uv`, which installs the packages `docs/requirements.txt` pins in an environment of their
own, and `gelatyx`, which it installs to format the Lua in the pages.
`ci/make-docs-site.sh build DIRECTORY` builds the site alone, without changing a page.

Every page says that this is a fork and leads to the page of the same name at wezterm.org, and a page
the fork did not change names that one as its canonical address (`mkdocs_fork.py`).

Look at [mkdocs serve](https://www.mkdocs.org/user-guide/cli/#mkdocs-serve) for more information on additional parameters.

### Operating system specific installation instructions?

There are a lot of targets out there.  Today we have docs that are Ubuntu biased
and I know that there are a lot of flavors of Linux. Rather than expand the README
with instructions for those, please translate the instructions into steps that
can be run in the [`get-deps`](https://github.com/jowharshamshiri/wsb-wezterm/blob/main/get-deps)
script.

## Contributing code

Yes please!

If you are new to the Rust language check out <https://doc.rust-lang.org/rust-by-example/>.

### Building from source

To build wsb-wezterm from source, you will need a local Rust toolchain, and a few platform-specific dependencies.
Follow the [Install from Source](docs/install/source.md) guide to get started!

Some platforms like Windows have a few specific steps, make sure to check the dedicated sections in the guide.

### Where to find things?

The `term` directory holds the core terminal model code. This is agnostic
of any windowing system. If you want to add support for terminal escape
sequences and that sort of thing, you probably want to be in the `term` directory.
Keep in mind that for maximal compatibility and utility `wsb-wezterm` aims to
be compatible with the `xterm` behavior.
https://invisible-island.net/xterm/ctlseqs/ctlseqs.html is a useful resource!

The `src` directory holds the code for the `wsb-wezterm` program. This is
the GUI renderer for the terminal model.  If you want to change something
about the GUI you want to be in the `src` dir.

### Iterating

I tend to iterate and sanity check as I develop using `cargo check`; it
will type-check your code without generating code which is much faster
than building everything in release mode:

```console
$ cargo check
```

Likewise, if you want to quickly check that something works, you can run it
in debug mode using:

```console
$ cargo run
```

This will produce a debug-instrumented binary with poor optimization. This will
give you more detail in the backtrace produced if you run `RUST_BACKTRACE=1 cargo run`.

If you get a panic and want to examine local variables, you'll need to use gdb:

```console
$ cargo build
$ gdb ./target/debug/wsb-wezterm
$ break rust_panic               # hit tab to complete the name of the panic symbol!
$ run
$ bt
```

Starting wsb-wezterm with `wsb-wezterm-gui start --always-new-process` is useful to ensure Mux logs are not
hidden in an background process started in an earlier test.

Start wsb-wezterm with `wsb-wezterm-gui --config-file ./test-conf.lua ……` to test a custom config file.


### Please include tests to cover your changes!

This will help ensure that your contributions keep working as things change.

You can run the existing tests using:

```console
$ cargo test --all
```

The tests in `wezterm/tests` drive a real `wsb-wezterm-mux-server`, so build
it, and the GUI, first: `cargo build -p wezterm -p wezterm-gui -p
wezterm-mux-server`. Those in `wezterm/tests/window.rs` show a GUI window on
the X display named by `WSB_WEZTERM_TEST_DISPLAY` and resize it with
`xdotool`; a virtual display will do:

```console
$ Xvfb :97 -screen 0 1600x1000x24 -nolisten tcp &
$ WSB_WEZTERM_TEST_DISPLAY=:97 cargo test -p wezterm --test window
```

There are some helper classes for writing tests for terminal behavior.
Here's [an example of a test to verify that the terminal contents
match expectations](https://github.com/wezterm/wezterm/blob/fd532a8c2fb3b56593597cf8be1775da1feda0a3/term/src/test/mod.rs#L314).

Please also make a point of adding comments to your tests to help
clarify the intent of the test!

This repository holds no definitions of test machines. The plans and scripts
that build wsb-wezterm and run its tests on clean Linux and Windows guests are
kept outside it, with the build that packages wsb-wezterm, and take the
commit they test from here.

### Keep the workspace free of warnings

```console
$ ci/check-warnings.sh
```

fails on any warning `rustc` gives in the workspace, its tests included, on
the platform you run it on. Fix the cause. Where only some platforms need
code that others warn about, put the `#[allow(...)]` or `#[cfg(...)]` on the
item that needs it.

### Testing in a NixOS VM

If you need to test wsb-wezterm in a clean desktop environment (e.g. to reproduce a
display server bug or verify a desktop integration), you can use the provided
NixOS VM configurations.

Two desktop variants are available:
- GNOME (`testing-on-gnome`)
- KDE Plasma (`testing-on-plasma`).

**Prerequisites:** Nix is installed, with flakes enabled (`experimental-features = nix-command flakes`).

**Workflow:**

```console
$ cargo build                                            # build wsb-wezterm locally
$ nixos-rebuild build-vm --flake ./nix#testing-on-plasma # build the Plasma VM image
$ REPO=$PWD ./result/bin/run-nixos-vm                    # start the VM
```

> [!NOTE]
> You might need to tweak desktop settings (e.g. the keyboard layout) on first VM start.
>
> The VM state is stored in `nixos.qcow2` in the current working directory on the host.

Inside the VM, open a terminal (e.g. _Console_ on GNOME, _Konsole_ on Plasma), then:

```console
$ cd repo                      # go into ~/repo
$ ./target/debug/wsb-wezterm-gui   # run wsb-wezterm for your tests
```

The host repository is mounted into the VM at `/home/dev/repo` via a 9p shared directory,
so changes on the host (rebuilds, test config file, ..) are immediately visible inside the VM.

Keep the VM running and make your changes locally, re-build wsb-wezterm on your host and kill/start
wsb-wezterm again in the VM for your tests.

> [!WARNING]
> The host repo is supposed to be mounted in read-write but I (@bew) don't know why changes in the
> repo are not actually propagated to the host. (PR welcome!)

### Please also include documentation if you are adding or changing behavior

This helps to keep things well-understood and working in the long term.
Don't worry if you're not a wordsmith or English isn't your first language as
I can help with that. It is more important to capture the intent of the
feature and having this written out in English also helps when it comes
to reviewing the code.

## Releasing

wsb-wezterm is released from bahramj.com's release line, as the other apps published there are:
a release builds the archive of each platform on a machine of that platform, signs the manifest
that lists them, and makes the Debian package from the Linux archives. The release's notes are
written there too. What a release needs from this repository is `wezterm-dist`:

```bash
cargo run --locked -p wezterm-dist -- release --platform linux-x86_64 \
    --notices THIRD-PARTY-NOTICES --out-dir out/dist
```

It builds the programs for the platform it runs on (`linux-x86_64`, `darwin-arm64`; Linux on
arm64 is not released, and is built from source) with the release line in its environment, the
five variables
`wezterm-release/release_line.rs` names, and writes `wsb-wezterm-<version>-<platform>.tar.gz`,
named by `version.txt`. On Linux its one directory `wsb-wezterm/` holds `wsb-wezterm`,
`wsb-wezterm-gui`, `wsb-wezterm-mux-server`, `wsb-wezterm-strip-ansi-escapes`,
`open-wsb-wezterm-here`, `LICENSE.md`, `THIRD-PARTY-NOTICES`, and under `share/` and `etc/` what a package puts in the
system's places: the desktop entry, the icon, the app's metadata, the file manager's extension,
the completions, the shell integration and the terminfo source. On macOS it is
`wsb-wezterm.app`, built for macOS 11 or later, with the terminfo entry compiled into it, as
built, and `LICENSE.md` and `THIRD-PARTY-NOTICES` in `Contents/Resources/`: whoever publishes it
signs it before it is published ([below](#signing-the-macos-app)). `--notices` names the file
holding the notices of the third-party software the programs are built from on that platform (each
crate compiled, the C libraries in `deps/`, the fonts): the release makes them from `Cargo.lock` and
this tree, and no archive is made without them. It
stops, saying why, unless the release line is given whole and `wsb-wezterm` carries it, no
program carries a path of the machine it was built on, `wsb-wezterm --version` names the
version, and `wsb-wezterm --build-info` names the version, the release line and the commit the
release is built from. That commit is the checkout's `HEAD`, which must hold nothing else, its
submodules included; a tree with no git metadata of its own is given it in
`WSB_WEZTERM_SOURCE_COMMIT` (forty lower-case hexadecimal digits), and a release given none there,
or given one its checkout is not, stops, naming it. The same files make the same archive, byte
for byte, with no AppleDouble `._` entry.

A Linux release runs on glibc 2.34 or newer. A program needs the glibc it is compiled and linked
against, not the one it is meant for: each symbol it takes from the C library is bound to the newest
version of it the linked library defines (`atan2f` linked against glibc 2.43 needs `GLIBC_2.43`,
from Rust as from C), and glibc 2.38's headers turn C's `strtol` into `__isoc23_strtol` in C23 and
with `_GNU_SOURCE`. So on Linux `wezterm-dist` compiles the C and C++ and links the programs with
zig, for `x86_64-linux-gnu.2.34`: zig carries glibc 2.34's headers and links against stand-ins of
its libraries that define only the symbol versions it has, and links C++ with its own libc++,
statically. OpenSSL, which a build from source on Linux takes from the system, is built from its
source and linked statically, as on macOS (`--features openssl/vendored`), so a release needs no
libssl of the machine's. It takes the `zig` on `PATH`, and stops, naming `PATH`, when there is none.
The system's other libraries (X11, xcb, xkbcommon, Wayland, fontconfig, zlib) are linked by name as
the building machine has them, and are the running machine's own. Their headers sit in
`/usr/include` among the machine's own glibc's: a build script names that folder when pkg-config says
a library's headers are there, and the compilers then search it, and its target's folder
(`/usr/include/x86_64-linux-gnu`), after glibc 2.34's headers and less every header of a name zig's
own folders hold, so C is compiled against glibc 2.34's headers alone whatever glibc the building
machine has. zig hands a call that compiles nothing, such as the `--version` cc-rs asks, to clang as
it is, and clang takes no glibc in a target: such a call is run for `x86_64-linux-gnu`, and one
asking where a toolchain's files are (`-print-file-name`) is refused, as clang would answer it about
the building machine's own. The compilers and the linker, zig's cache and the copy of the header
folders less glibc's are made in a temporary folder of their own, in the system's folder for
temporary files (`TMPDIR`), outside cargo's build folder, and removed when the build ends: they
hold symbolic links (the copy is made of links, and zig keeps an `lld.id` link beside each library
it links and caches), and the build folder, which is kept for the next build in a cache that takes
no link, must hold none. So zig builds its stand-in libraries and libc++ again for each release. On
every platform a build that leaves a symbolic link in cargo's build folder stops, naming the links.
Before archiving, it reads each program's version needs with `readelf` and stops, naming each one,
if a program needs a glibc version newer than 2.34, or one that names no glibc release, unless the
need is weak, which the dynamic loader passes over.

wsb-wezterm-dist's tests check this on any Linux machine, whatever its glibc: they compile C as C23
with `_GNU_SOURCE`, C++, and Rust calling functions whose newest versions are newer than 2.34
(`hypot`, `cfgetispeed`, `atan2f`, `coshf`), and a library there is only a static archive of, named
without its kind as a build script names the OpenSSL built from source, link them as a release is
linked, and check that the program needs no glibc newer than 2.34 and runs; that the check names
a program's need of a newer version of a stand-in glibc; that C naming `/usr/include` compiles
against glibc 2.34's headers, and C and C++ naming a stand-in for it, holding a library's headers
and C library headers that stop a compile reaching them, find the library's and none of the
others; that the compilers answer `--version`, `-dumpmachine` and the other questions about
themselves; that zig, compiling and linking with the copy of a header folder, leaves no symbolic
link in the folder it builds in and nothing once it is done, though its own folder holds links
while it is used; and that a build folder holding a symbolic link, to a file, a folder or nothing,
is refused, naming each. They need `zig`, `cc` and `readelf` on `PATH`, and `stdlib.h` in
`/usr/include`, and fail naming the one they do not find.

A build given no release line, `cargo build` included, is a build from source:
`wsb-wezterm upgrade` says it has no release line to follow.

## Signing the macOS app

wsb-wezterm names no signing identity of its own: whoever packages or publishes `wsb-wezterm.app`
signs it with theirs. `ci/deploy.sh` on macOS runs the program `WSB_WEZTERM_MACOS_SIGNER` names on
the app it assembled, as `<program> <path to wsb-wezterm.app>`, before it zips it, and stops
without one, naming the variable: it never packages the app unsigned or signed ad hoc. A release
archive from `wezterm-dist` holds the app as built, for its publisher to sign before publishing.

What macOS keeps a grant against (Accessibility, Screen Recording, Full Disk Access, Automation)
is the app's designated requirement. For a grant to hold from one build to the next, a signer
gives every build the same one, naming no hash of the code: each program in `Contents/MacOS`
other than the bundle's executable signed first, then the bundle as `com.bahramj.wsb-wezterm`, its
Info.plist's identifier, each under a requirement such as `identifier "<identifier>" and anchor
apple generic and certificate leaf[subject.OU] = <team>`, and with the hardened runtime and a
secure timestamp where the app is to be notarized. A requirement that names the team rather than
the certificate holds across renewals of the certificate too.

## Submitting a Pull Request

After considering all of the above, and once you've prepared your contribution
and are ready to submit it, you'll need to create a pull request.

If you're new to GitHub Pull Requests, read through
https://help.github.com/articles/creating-a-pull-request/ to understand
how the process works.

### Before you submit your code

Make sure that the tests are working and that the code is correctly
formatted otherwise the continuous integration system will fail your build:

```console
$ rustup component add rustfmt-preview          # you only need to do this once
$ cargo test --all
$ cargo fmt --all
$ ci/check-warnings.sh
```

## The `upstream` branch: offering a change to WezTerm

wsb-wezterm's `main` began as a single commit holding WezTerm's tree at
[wezterm/wezterm@e68a8ec](https://github.com/wezterm/wezterm/commit/e68a8ec27727fbbda15e07f0a0737cd5e16481f6),
so it shares no history with WezTerm and none of its commits can go to
WezTerm as a pull request. The branch `upstream` can: it is WezTerm's `main`
with each change of this fork on top as a commit of its own, in the order
they build. Its tree is `main`'s, apart from what WezTerm has changed since
`main`'s base. `main` stays the branch that is built and released.

`upstream` only moves forward: it is never rebased or force-pushed.

### Carrying a change from `main` to `upstream`

Each commit that lands on `main` is carried to `upstream` once it is on
`main`, as a commit of its own with its message as it is:

```console
$ git fetch origin
$ git switch upstream
$ git merge --ff-only origin/upstream
$ git cherry-pick <commit on main>
$ cargo build -p wezterm -p wezterm-gui -p wezterm-mux-server
$ git push origin upstream
```

A conflict comes from something WezTerm changed since `main`'s base; resolve
it as `main` would have, had it had WezTerm's change, and say so in the
commit message. A commit that changes only what `upstream` does not hold is
left out. Then check that `git diff origin/main upstream` still shows only
WezTerm's own changes since `main`'s base and their resolutions.

To take WezTerm's later commits into `upstream`, merge WezTerm's `main` into
it:

```console
$ git fetch https://github.com/wezterm/wezterm.git main
$ git switch upstream
$ git merge FETCH_HEAD
```

### Opening a pull request to WezTerm

A change that suits WezTerm, a general fix or feature, goes to it as a pull
request of its own, from a topic branch made off WezTerm's `main` with the
change's commit from `upstream`:

```console
$ git fetch https://github.com/wezterm/wezterm.git main
$ git switch -c <topic> FETCH_HEAD
$ git cherry-pick <commit on upstream>
$ cargo test --all
$ git push origin <topic>
```

and the pull request is opened from `<topic>` against `wezterm/wezterm`'s
`main`. The changes that `upstream` holds below the commit that gives this
fork its own names are written in WezTerm's names, and cherry-pick onto
WezTerm's `main` as they are. Those above it are written in this fork's
names, and the topic branch's commit gives them WezTerm's. A pull request
leaves out what belongs to this fork alone: its `README.md`, its
`version.txt` and its names. A change that builds on one of this fork's own
is first rewritten on WezTerm's `main`.

What stays this fork's own, and is never offered: its names (the programs,
the application id, the configuration and environment), its packaging and
versioning, `cli relay`, the free arrangement of a tab's panes through the
cli and the multiplexer protocol, and a tab resized as a whole by the
multiplexer.
