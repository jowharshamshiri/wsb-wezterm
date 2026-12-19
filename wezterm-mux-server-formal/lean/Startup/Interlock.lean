import Lungo

/-!
# The multiplexer server's start-up and stop, as one interlock

The server listens before it opens its first panes: its configuration's `mux-startup` event, which
may open panes of its own, then the program it was given. A stop (SIGTERM, SIGINT or SIGHUP) can
arrive at any point. Start-up and stop go through one interlock, in one of four phases:

- `starting`: the server listens and is not opening panes just now; start-up is not done;
- `spawning stopAsked`: it is opening panes (running `mux-startup`, or spawning the program it was
  given), and a stop that arrived meanwhile waits for it (`stopAsked`);
- `started`: start-up is done;
- `stopped`: the server is stopping, and opens no pane again.

A spawn begins (`begin`) only when the interlock lets it (`spawn`); once it is over, its panes are
in the multiplexer (`spawned`, `last` when it ends start-up). A stop that arrives while the server
is not opening panes closes every pane it has at once (`close`): before the first pane, there is
none, and the server exits having started nothing. A stop that arrives during a spawn waits for it
(`wait`), and closes once it is over, its panes among those closed, so each of them gets an end the
server keeps, readable until its program ends. Once stopped, a spawn about to begin is skipped
(`skip`). An event that cannot happen in a phase is refused (`refuse`), and changes nothing.

Proved: once a stop arrives, nothing is spawned again (`nothing_spawns_after_a_stop`); a close
stops the server (`a_close_stops_the_server`), and never comes while a spawn runs on, only at its
end (`a_spawn_is_closed_only_at_its_end`); a stopped server closes nothing again
(`a_stopped_server_closes_nothing_again`); and every stop closes, once the spawn it waits for, if
any, is over (`every_stop_closes`): no stop leaves a pane spawned and unclosed. What the server
reports of its start-up says stopping exactly when a stop has arrived
(`it_reports_stopping_exactly_once_asked`), and started only once start-up is done
(`it_reports_started_only_when_started`).
-/

namespace Startup.Interlock

/-- Where the server's start-up is. -/
inductive Phase where
  /-- Listening, not opening panes just now; start-up is not done. -/
  | starting
  /-- Opening panes; `stopAsked` when a stop waits for it to end. -/
  | spawning (stopAsked : Bool)
  /-- Start-up is done. -/
  | started
  /-- Stopping: no pane is opened again. -/
  | stopped
  deriving Repr, DecidableEq

/-- What happens to the server's start-up. -/
inductive Event where
  /-- The server is about to open panes. -/
  | begin
  /-- The panes it was opening are in the multiplexer; `last` when that ends start-up. -/
  | spawned (last : Bool)
  /-- A stop signal arrived. -/
  | stop
  deriving Repr, DecidableEq

/-- What the server does on an event. -/
inductive Act where
  /-- Open the panes. -/
  | spawn
  /-- Open nothing: the server is stopping. -/
  | skip
  /-- The stop waits for the spawn under way. -/
  | wait
  /-- Close every pane, keeping each one's end until its program ends, then exit. -/
  | close
  /-- Nothing to do. -/
  | nothing
  /-- The event cannot happen in this phase. -/
  | refuse
  deriving Repr, DecidableEq

/-- The phase an event leaves, and what the server does on it. -/
def step : Phase → Event → Phase × Act
  | .starting, .begin => (.spawning false, .spawn)
  | .starting, .stop => (.stopped, .close)
  | .spawning false, .stop => (.spawning true, .wait)
  | .spawning true, .stop => (.spawning true, .nothing)
  | .spawning false, .spawned true => (.started, .nothing)
  | .spawning false, .spawned false => (.starting, .nothing)
  | .spawning true, .spawned _ => (.stopped, .close)
  | .started, .stop => (.stopped, .close)
  | .stopped, .begin => (.stopped, .skip)
  | .stopped, .stop => (.stopped, .nothing)
  | phase, _ => (phase, .refuse)

/-- The phase a run of events leaves, from `phase`, and what the server does on each. -/
def run : Phase → List Event → Phase × List Act
  | phase, [] => (phase, [])
  | phase, event :: events =>
    ((run (step phase event).1 events).1, (step phase event).2 :: (run (step phase event).1 events).2)

/-- Whether a stop has arrived. -/
def stopAsked : Phase → Bool
  | .spawning asked => asked
  | .stopped => true
  | _ => false

theorem asked_stays_asked (phase : Phase) (event : Event) (h : stopAsked phase = true) :
    stopAsked (step phase event).1 = true := by
  rcases phase with _ | (_ | _) | _ | _ <;> rcases event with _ | (_ | _) | _ <;>
    simp_all [step, stopAsked]

theorem an_asked_step_spawns_nothing (phase : Phase) (event : Event) (h : stopAsked phase = true) :
    (step phase event).2 ≠ .spawn := by
  rcases phase with _ | (_ | _) | _ | _ <;> rcases event with _ | (_ | _) | _ <;>
    simp_all [step, stopAsked]

theorem an_asked_run_spawns_nothing (phase : Phase) (events : List Event) (h : stopAsked phase = true) :
    Act.spawn ∉ (run phase events).2 := by
  induction events generalizing phase with
  | nil => simp [run]
  | cons event events ih =>
    simp only [run, List.mem_cons, not_or]
    exact ⟨fun e => an_asked_step_spawns_nothing phase event h e.symm,
      ih _ (asked_stays_asked phase event h)⟩

/-- Once a stop arrives, in whatever phase, nothing is spawned again: a stop before the first pane
means that pane is never spawned. -/
@[lungo_claim "lungo.law" subject step]
theorem nothing_spawns_after_a_stop (phase : Phase) (events : List Event) :
    Act.spawn ∉ (run (step phase .stop).1 events).2 := by
  apply an_asked_run_spawns_nothing
  cases phase with
  | spawning asked => cases asked <;> simp [step, stopAsked]
  | _ => simp [step, stopAsked]

/-- A close stops the server. -/
@[lungo_claim "lungo.law" subject step]
theorem a_close_stops_the_server (phase : Phase) (event : Event) (h : (step phase event).2 = .close) :
    (step phase event).1 = .stopped := by
  rcases phase with _ | (_ | _) | _ | _ <;> rcases event with _ | (_ | _) | _ <;> simp_all [step]

/-- While a spawn runs on, nothing closes: a close during a spawn comes only at its end, once its
panes are in the multiplexer. -/
@[lungo_claim "lungo.law" subject step]
theorem a_spawn_is_closed_only_at_its_end (asked : Bool) (event : Event)
    (h : (step (.spawning asked) event).2 = .close) : ∃ last, event = .spawned last := by
  cases asked <;> rcases event with _ | (_ | _) | _ <;> simp_all [step]

/-- A stop that arrives during a spawn waits for it, and closes once it is over. -/
@[lungo_claim "lungo.law" subject step]
theorem a_stop_during_a_spawn_waits_for_it (last : Bool) :
    step (.spawning false) .stop = (.spawning true, .wait) ∧
      step (.spawning true) (.spawned last) = (.stopped, .close) := by
  cases last <;> simp [step]

/-- A stopped server stays stopped, and closes nothing again. -/
@[lungo_claim "lungo.law" subject run]
theorem a_stopped_server_closes_nothing_again (events : List Event) :
    (run .stopped events).1 = .stopped ∧ Act.close ∉ (run .stopped events).2 := by
  induction events with
  | nil => simp [run]
  | cons event events ih =>
    have stays : (step .stopped event).1 = .stopped := by
      rcases event with _ | (_ | _) | _ <;> simp [step]
    have quiet : (step .stopped event).2 ≠ .close := by
      rcases event with _ | (_ | _) | _ <;> simp [step]
    simp only [run, stays, List.mem_cons, not_or]
    exact ⟨ih.1, fun e => quiet e.symm, ih.2⟩

theorem a_waiting_stop_closes_or_waits (events : List Event) :
    Act.close ∈ (run (.spawning true) events).2 ∨ (run (.spawning true) events).1 = .spawning true := by
  induction events with
  | nil => simp [run]
  | cons event events ih =>
    cases event with
    | spawned last => cases last <;> simp [run, step]
    | begin =>
      have : step (.spawning true) .begin = (.spawning true, .refuse) := by simp [step]
      simp only [run, this, List.mem_cons]
      rcases ih with h | h
      · exact Or.inl (Or.inr h)
      · exact Or.inr h
    | stop =>
      have : step (.spawning true) .stop = (.spawning true, .nothing) := by simp [step]
      simp only [run, this, List.mem_cons]
      rcases ih with h | h
      · exact Or.inl (Or.inr h)
      · exact Or.inr h

theorem unasked_stays_unasked (phase : Phase) (event : Event) (h : stopAsked phase = false)
    (other : event ≠ .stop) : stopAsked (step phase event).1 = false := by
  rcases phase with _ | (_ | _) | _ | _ <;> rcases event with _ | (_ | _) | _ <;>
    simp_all [step, stopAsked]

/-- Every stop that arrives before the server is stopping closes every pane, once the spawn it
waits for, if any, is over: no stop leaves a pane spawned and unclosed. -/
@[lungo_claim "lungo.law" subject run]
theorem every_stop_closes (phase : Phase) (events : List Event) (h : stopAsked phase = false)
    (stopped : Event.stop ∈ events) :
    Act.close ∈ (run phase events).2 ∨ (run phase events).1 = .spawning true := by
  induction events generalizing phase with
  | nil => simp at stopped
  | cons event events ih =>
    by_cases is_stop : event = .stop
    · subst is_stop
      cases phase with
      | starting => simp [run, step]
      | started => simp [run, step]
      | stopped => simp [stopAsked] at h
      | spawning asked =>
        cases asked with
        | true => simp [stopAsked] at h
        | false =>
          have : step (.spawning false) .stop = (.spawning true, .wait) := by simp [step]
          simp only [run, this, List.mem_cons]
          rcases a_waiting_stop_closes_or_waits events with c | c
          · exact Or.inl (Or.inr c)
          · exact Or.inr c
    · have rest : Event.stop ∈ events := by
        rcases List.mem_cons.mp stopped with e | e
        · exact absurd e.symm is_stop
        · exact e
      simp only [run, List.mem_cons]
      rcases ih _ (unasked_stays_unasked phase event h is_stop) rest with c | c
      · exact Or.inl (Or.inr c)
      · exact Or.inr c

/-- What the server says of its start-up when asked. -/
inductive Report where
  /-- It is still opening its first panes. -/
  | starting
  /-- Start-up is done. -/
  | started
  /-- A stop arrived: it is stopping, or will once the spawn under way is over. -/
  | stopping
  deriving Repr, DecidableEq

/-- What the server says of its start-up in `phase`. -/
def report : Phase → Report
  | .starting => .starting
  | .spawning false => .starting
  | .spawning true => .stopping
  | .started => .started
  | .stopped => .stopping

/-- The server says it is stopping exactly when a stop has arrived. -/
@[lungo_claim "lungo.law" subject report]
theorem it_reports_stopping_exactly_once_asked (phase : Phase) :
    report phase = .stopping ↔ stopAsked phase = true := by
  cases phase with
  | spawning asked => cases asked <;> simp [report, stopAsked]
  | _ => simp [report, stopAsked]

/-- The server says it started only once start-up is done. -/
@[lungo_claim "lungo.law" subject report]
theorem it_reports_started_only_when_started (phase : Phase) :
    report phase = .started ↔ phase = .started := by
  cases phase with
  | spawning asked => cases asked <;> simp [report]
  | _ => simp [report]

end Startup.Interlock
