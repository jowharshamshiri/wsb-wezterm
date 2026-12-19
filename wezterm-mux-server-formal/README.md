# wezterm-mux-server-formal

The multiplexer server's start-up interlock, written and proved in Lean 4 and
generated into Rust by [lungo](https://github.com/machinefabric/lungo-rs). The
Lean project is in `lean/`; the Rust lungo generates from it is committed in
`src/generated/`, so building wsb-wezterm needs no Lean: only the `lungo`
runtime crate.

## The interlock

`lean/Startup/Interlock.lean`, `interlock::step` and `interlock::report`.
The server listens before it opens its first panes: its `mux-startup` event's,
then the program it was given. Start-up and a stop (SIGTERM, SIGINT or SIGHUP)
go through one interlock, in one of four phases: `starting` (listening, not
opening panes just now), `spawning` (opening panes, with whether a stop waits
for it), `started` and `stopped`. A spawn begins only when the interlock lets
it; a stop closes every pane at once when no spawn is under way, and
otherwise waits for the spawn and closes once it is over; once a stop has
arrived, no spawn begins. It proves:

- once a stop arrives, in whatever phase, nothing is spawned again;
- a close stops the server, and never comes while a spawn runs on, only at
  its end;
- a stop during a spawn waits for it, and closes once it is over;
- a stopped server closes nothing again;
- every stop closes, once the spawn it waits for, if any, is over: no stop
  leaves a pane spawned and unclosed;
- the server reports `stopping` exactly when a stop has arrived, and
  `started` only once start-up is done.

`wezterm-mux-server-impl`'s `startup` module runs it, and
[`wsb-wezterm cli startup`](../docs/cli/cli/startup.md) reports it.

## Changing it

Change the Lean, prove what it claims, and generate the Rust again, from this
folder, with the lungo release `Cargo.toml` pins as its runtime (lungo installs
the Lean `lean/lean-toolchain` names through elan):

```console
lungo setup
lungo generate            # writes src/generated
lungo generate --verify   # checks src/generated is what the Lean generates now
lungo assurance           # what each export claims, and that every claim is proved
```

`ci/check-formal.sh` runs the last two with that release, so a change to the
Lean that was not generated again fails it. Each export is listed in
`lungo.toml` and carries at least one `@[lungo_claim]` theorem naming it;
generation fails when a claim is removed or rests on `sorry`, and the crate's
tests check that every export carries a proved claim and that the runtime, the
Lean package and the Lean toolchain name the release that generated the code.
