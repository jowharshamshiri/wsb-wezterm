# `wsb-wezterm cli set-layout`

{{since('nightly')}}

*Run `wsb-wezterm cli set-layout --help` to see more help*

Gives a tab a whole layout in one step, read as JSON from stdin, and prints
the layout the tab then has, as [get-layout](get-layout.md) does.

The tab is the one given by `--tab-id`, else the tab that holds `--pane-id`,
else the tab of the current pane (see [Targeting Panes](index.md#targeting-panes)).

```console
$ wsb-wezterm cli set-layout --pane-id 0 < layout.json
```

where `layout.json` holds:

```json
{"root": {"split": {"direction": "horizontal", "first_cells": 30,
  "first": {"pane": {"id": 0}},
  "second": {"split": {"direction": "vertical", "first_percent": 30,
    "first": {"pane": {"spawn": {"args": ["htop"]}}},
    "second": {"pane": {"id": 7, "active": true}}}}}}}
```

The layout is `{"root": NODE}`, and a `NODE` is a split or a pane:

* `{"split": {"direction": D, "first": NODE, "second": NODE}}` divides its place
  in two. `direction` is `horizontal` (side by side, `first` on the left) or
  `vertical` (stacked, `first` on top). The size of `first` along the split is
  `"first_cells": N` cells, or `"first_percent": P` percent of the cells both
  parts share (all but the divider's); without either, half of them. The
  second part gets the rest.
* `{"pane": {"id": N}}` is a pane already in the multiplexer: one of this tab,
  or of another tab, which moves here. A tab left without panes closes.
* `{"pane": {"spawn": {"args": [...], "cwd": DIR}}}` is a new pane, spawned in
  the domain of the tab's focused pane. Without `args` it runs the default
  program; without `cwd` it starts in the focused pane's working directory.
  A relative `cwd` is taken from the command's own.
* A pane may also have `"active": true`, to get the focus, or
  `"zoomed": true`, to be zoomed and focused. One pane at most has either.
  Without them, the focused pane keeps the focus while it is in the tab.

The multiplexer applies the layout in one step, and every client attached to
the tab shows it.

## A layout of another size

With `--cols C --rows R`, the layout's sizes, `first_cells` and
`first_percent`, are those of a tab of C by R cells:

```console
$ wsb-wezterm cli set-layout --pane-id 0 --cols 240 --rows 68 < layout.json
```

The multiplexer lays the layout out at that size, and then gives it the
tab's own size as a resize does: each split's first part keeps its share of
the cells both parts share, to the nearest cell, and each part keeps a cell
for each of its panes and dividers. It does both in the same step, so the
layout comes out in proportion whatever size the tab has as the layout
reaches it, as when a desktop window sizes the tab. A layout given at the
tab's own size comes out exactly as given.

Without them, the sizes are those of the tab as the command asks. A tab
resized while the layout's new panes are spawned gives the layout its new
size the same way.

The command refuses a layout, changing nothing and naming the reason, when:

* it leaves out a pane of the tab: close the pane first, or place it;
* it names a pane twice, or a pane that does not exist;
* a split's sizes do not fit the size they are of: every pane needs at least
  one cell each way, and every divider one cell. The error names the split
  by its place, such as `root.second.first`;
* the tab is smaller than the layout's panes and dividers need, one cell
  each, as the command asks or once its new panes are spawned;
* it has a field this page does not list. The layout `get-layout` prints is
  not taken back as it is, because its places, sizes and titles cannot be set.

It also refuses the panes of a domain this multiplexer only mirrors (a GUI
attached to a multiplexer server, or tmux): run the command against that
domain's multiplexer instead.

## Synopsis

```console
{% include "../../examples/cmd-synopsis-wsb-wezterm-cli-set-layout--help.txt" %}
```
