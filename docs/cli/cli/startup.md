# `wsb-wezterm cli startup`

{{since('nightly')}}

*Run `wsb-wezterm cli startup --help` to see more help*

Prints where a multiplexer server's start-up is, as JSON, and the pane of the
program the server was started with once it has opened it. A program that
starts a server with a program of its own, such as
`wsb-wezterm-mux-server -- my-program`, asks here which pane runs it.

```console
$ wsb-wezterm cli startup
{"state":"started","pane_id":2}
```

| `state` | |
|---|---|
| `starting` | The server listens and is still opening its first panes: those its [mux-startup](../../config/lua/mux-events/mux-startup.md) event opens, then the program it was given. `pane_id` is `null` |
| `started` | Its first panes are open. `pane_id` is the pane of the program it was given, or, given none, of the default program it ran; `null` when it ran neither, because its `mux-startup` event opened panes and it was given no program |
| `stopping` | A stop arrived (below): it is stopping, or will once the panes it is opening are open |

A multiplexer that has no start-up of its own, such as the one a GUI runs, has
nothing to say: the command says so and exits with status 3. Any other
failure, such as no multiplexer answering, exits with 1.

## The program a server is given

A server started with a program always runs it, in a window of its own,
whatever its `mux-startup` event opened: the event's panes first, then the
program's window. A server given no program runs the default program only
where its `mux-startup` event opened no pane.

## A server stopped while it starts

A server takes over SIGTERM, SIGINT and SIGHUP before it listens, and a stop
closes every pane before the server exits ([pane-end](pane-end.md#a-server-that-is-stopped)).
A stop that arrives while the server is starting goes through one interlock
with its start-up:

- A stop that arrives before the server opens its first panes means they are
  never opened: the server exits with status 0 having started nothing, and the
  program it was given never runs.
- A stop that arrives while the server is opening panes, running its
  `mux-startup` event or spawning the program it was given, waits until they
  are open. It then closes them as any stop does, each keeping its end until
  its program has ended, and the server opens no pane after it.

So a stop never leaves a pane opened and not closed, nor one whose end the
server does not keep. The interlock is written and proved in Lean, and
generated into Rust by lungo, in `wezterm-mux-server-formal`.

## Synopsis

```console
{% include "../../examples/cmd-synopsis-wsb-wezterm-cli-startup--help.txt" %}
```
