# Robustness

What Orbit promises when things go wrong, and the test that proves each promise. "Mock" tests
run in `cargo test` with simulated devices and paused time; "device" checks were run by hand on
an Android 17 emulator.

## Waiting

| Promise | How | Proof |
| --- | --- | --- |
| No fixed sleeps are needed | Every step that needs an element polls until it is there and the screen is still | `runner/tests/run.rs: login_passes_despite_delay_animation_and_clock` |
| Polling does not hammer the device | Interval starts at 100 ms and backs off ×1.5 to 500 ms; once the element is found it polls fast (every 50 ms) until the screen settles | `wait.rs: backoff_is_bounded` |
| Clocks and spinners do not block settling | Progress bars are always ignored; a node whose text changes twice in place is learned as volatile | `wait.rs: a_ticking_clock_is_learned_and_ignored` |
| A one-off change ("Loading…" → "Done") is waited out, not ignored | One change is not enough to call a node volatile | same test, last assertions |
| An unchanged screen after a touch is not trusted at once | Two equal reads count only when the screen changed since the action, or 300 ms after it: before that both may show the old screen | `wait.rs: it_knows_whether_the_screen_reacted_to_the_action`, `exec.rs: poll` |
| A permission dialog is tapped where it ends | Android's dialog slides up for about 0.45 s and holds touches back until it has arrived, so a place read on the way is wrong. Before touching one, the driver waits for window animations to end and the runner reads again | `run.rs: a_permission_dialog_is_tapped_where_it_ends` |
| Back is not lost on a page that is still changing | Before `key: back`, a still screen is waited for when an action came before it | `run.rs: back_waits_for_the_page_to_stop_changing` |
| Not covered: a window over a dialog | Android itself refuses touches on a permission dialog that a floating window covers. Close the floating window | none |
| A permanent animation does not fail tests | After the settle budget (3 s) the step proceeds and logs a warning | `exec.rs: poll` |
| A screen is not read twice for nothing | A read confirmed still less than 100 ms ago, with no action since, also serves the next step; loop rounds and `wait: settle` always read anew | `exec.rs: poll`; test `a_screen_just_confirmed_still_is_not_read_again` |
| Android reads are already idle | `uiautomator dump` waits for idle itself, so one read counts as settled | `Driver::hierarchy_is_settled` |
| Conditions (`if`, `when`) are fast | They read the screen once and do not wait; docs say to `wait` for outcomes first | docs/FLOW_FORMAT.md, examples/flows/login-data.yaml |
| Typing is not lost after a screen change | A bare `type` waits for a focused text field (or a visible keyboard) | device: Settings search (it failed before the fix) |
| No letter is lost after clearing a field | The text is selected and deleted like a person does, not set from outside | device: `examples/android/typing.yaml` (it failed in 4 of 6 runs before the fix, in 0 of 4 after) |
| The keyboard does not hide targets | After typing, a tap low on the screen first hides the keyboard if it is up | `exec.rs: locate` |

## Failing well

| Promise | Proof |
| --- | --- |
| A missing element names similar ones (`"Sing in"` → `"Sign in"`) and the foreground app | `missing_element_fails_with_hint_and_screenshot`, CLI `run_failure_exits_1_...` |
| A failed step saves a screenshot, linked from all three reports | same tests |
| App crashes and ANRs fail the flow with the dialog text | `crash_dialog_fails_the_flow` |
| A flow cannot run forever (`timeout:` per flow, default 10 min) | `flow_timeout_fails` |
| A screen that `uiautomator` cannot read fails in about 11 s with an explanation, instead of 3 × 11 s retries | device: Settings → About |
| Test failures and infrastructure errors are different (`failed` vs `error`, exit 1 vs 3) | `disconnect_is_an_infra_error`, `without_requeue_a_disconnect_is_an_error...` |
| Invalid flows never touch a device | CLI `run_with_invalid_flow_exits_2_before_touching_devices` |

## Many devices

| Promise | Proof |
| --- | --- |
| A device runs one flow at a time | `assert_one_job_per_device` in every scheduler test |
| `needs: [name]` flows never overlap, even on different devices | `resource_locks_never_overlap` |
| A disconnected device is dropped, its work moves to healthy devices (`--retry-other-device`) | `unplugged_devices_requeue_work_elsewhere` |
| Random unplugs under load lose no work | `stress_random_disconnects`: 5 rounds × 40 flows × 8 devices × 3 unplugs |
| A pass after a failure on the same device is **flaky**, never plain green | `a_pass_after_a_failure_is_flaky_not_green` |
| A pass on another device after a disconnect is plain green (with a note) | scheduler logic, `unplugged_devices_requeue...` |
| Platform filters and `--parallel` are respected | `platform_filter_and_parallel_cap` |
| Flows no device can run are `skipped`, with the reason | `no_matching_device_is_skipped` |
| `--fail-fast` cancels the rest; they are reported `cancelled` | `fail_fast_cancels_the_rest` |
| `--shard i/n` splits deterministically and completely | `sharding_is_round_robin_and_complete` |

## Cancel and cleanup

| Promise | Proof |
| --- | --- |
| Ctrl-C stops promptly, runs teardown (30 s grace), still writes reports | `cancellation_stops_and_still_runs_teardown`; device: SIGINT mid-run, teardown `stop` ran, exit 3 |
| Every step left unstarted after cancel is reported `cancelled` | `cancel_mid_run_reports_everything_and_leaks_nothing` |
| No tasks leak after a run | same test checks `num_alive_tasks() == 0` |
| No adb child processes are left | every adb call uses `kill_on_drop` and a timeout; device: after SIGINT only the adb server remained |
| A second Ctrl-C exits at once | `run.rs` signal handler |
| The Android agent never outlives a run | it talks over the `adb shell` pipes (no port forward); the shell child uses `kill_on_drop`, and the agent exits when its stdin closes, which also covers a hard exit of Orbit. Device: after SIGINT mid-run, no agent process on the phone, no adb child, no forward |
| A broken agent does not break the run | a failed request restarts it once; a second failure switches that device to uiautomator for the rest of the run; an `ERR` answer is a normal step failure |
| A device that dies mid-run ends the flow as `error` (exit 3) without hanging | device: emulator killed during a step, run ended 1.2 s later, device marked unhealthy, reports written, no adb child left |

## Known limits

- Without the agent (very old Android, locked-down devices, `ORBIT_ANDROID_AGENT=0`) the
  driver falls back to `uiautomator dump`: about 2 s per read, no screens that never go idle,
  ASCII-only typing.
- Text that no keyboard key produces is set on the focused field through accessibility
  (`ACTION_SET_TEXT`), not typed key by key; apps that only listen to key events miss it.
- If the agent dies in the middle of a tap, the fallback may send that tap again.
- The mock models focus, but not every Android focus quirk; device checks cover the rest.
