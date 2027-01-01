---
name: orbit
description: Use when testing a mobile app on Android devices, emulators, iPhones, iPads or iOS simulators with the `orbit` command. Covers writing or fixing YAML flows, running one test on many devices, finding why a run failed, measuring CPU, memory, data use or janky frames, and setting up mobile UI tests in CI. Also for errors such as "not found after 10.0s", "undefined variable" or "reached the end of the list".
---

# Orbit

Orbit runs YAML flows on phones, emulators and simulators. Work from what is on the screen, not
from what the source code suggests: read the screen, write a step, run it, read the result.

Written for Orbit 0.3. `orbit --version` and `orbit <command> --help` settle any difference.

- Every step, option and variable: [FLOW_FORMAT.md](FLOW_FORMAT.md). Read it before using a step
  that is not shown below.
- Every way to name an element: [SELECTORS.md](SELECTORS.md).

If `orbit` is not installed, give the user this line and ask before running it:

```sh
curl -fsSL https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest/download/install.sh | sh
```

## Before touching a device

Runs really tap, type and send. Ask the user first when a flow would do any of these:

- run on a device they did not name. Without `-d`, `orbit run` uses every ready Android device.
- erase data or sign out: `launch: { clear: true }`, `clear_data`, `uninstall`, a log out button.
- buy, send, post or delete something in a real account.

## Work loop

```sh
orbit doctor                                   # setup problems and how to fix them
orbit devices                                  # names and IDs for -d
orbit inspect -d <device>                      # the screen now, with a selector for each element
orbit validate --strict flows/                 # no device needed
orbit run flows/login.yaml -d <device> -v      # every step with its time
```

Simulators and iPhones are used only when named with `-d`. Boot a simulator with
`xcrun simctl boot <UDID>`. Start an Android emulator with `emulator -avd <name>`.

## A flow

```yaml
version: 1
name: Buy a lamp
app: com.example.shop            # or { android: com.example.shop, ios: com.example.Shop }
steps:
  - launch
  - tap: { id: email }
  - type: "${EMAIL}"
  - tap: { id: password }
  - type: "${PASSWORD}"
  - tap: "Log in"
  - assert: { visible: Welcome, timeout: 20s }
  - wait: { visible: { id: product_list }, timeout: 20s }   # loaded, before scrolling
  - scroll_until: { visible: "Blue lamp", max: 30 }
  - tap: "Blue lamp"
  - assert: { visible: "Add to cart" }
teardown:
  - stop
```

- Prefer `id`, then text, then a relation (`below`, `inside`). `point` is the last resort.
- `launch` restarts an app that is already open. `launch: { stop: false }` brings it back as it was.
- `tap` and `assert` wait up to 10 s by themselves. For something slower, set `timeout` on the
  step. Do not add fixed waits.
- `if` and `when` look once and do not wait. Put a `wait` before them.
- `scroll_until` does not wait. It fails with "reached the end of the list" when a scroll changes
  nothing, so wait for the list first. If the list loads more pages while scrolling:

```yaml
  - repeat:
      until: { visible: "Blue lamp" }
      max: 8
      steps:
        - scroll_until: { visible: "Blue lamp", max: 30 }
          optional: true
        - wait: { visible: "Blue lamp", timeout: 3s }
          optional: true
    optional: true                       # reaching max is a failure; let the assert report it
  - assert: { visible: "Blue lamp" }     # names what is missing if it never came
```

## Passwords

Write `${PASSWORD}` in the flow and give the value in one of these ways:

- a `.env` file beside the flow or up to four folders above it: `PASSWORD=...`. Check that git
  ignores it.
- the shell or a CI secret, with the prefix `ORBIT_`: `ORBIT_PASSWORD=...`. The flow still says
  `${PASSWORD}`.

`-e PASSWORD=...` is for values that are not secret: other programs on the computer can see
it, and Orbit 0.2.0 also wrote it into `report.json` and `report.html`. `validate` does not notice a variable that nobody set. The run
stops with "undefined variable".

## Many devices

| Wanted | Command |
| --- | --- |
| The same test on every device | `orbit run flows/login.yaml --replicate -d A -d B` |
| The same test on every ready Android device | `orbit run flows/login.yaml --replicate` |
| Many tests shared out, to finish sooner | `orbit run flows/ -d A -d B` |
| At most N at once | add `--parallel N` |
| Part of the suite on each CI machine | `--shard 1/4` |
| Start devices that are off, no window, and turn them off after | `-d "iPhone 18 Pro" -d Pixel_9a --start hidden --stop-after` |
| One device after the other (least memory) | add `--order one-by-one` |
| Start or turn off by hand | `orbit devices start NAME [--window]`, `orbit devices stop NAME` |
| Names of devices that are off | `orbit devices --all` |

The last four need Orbit 0.3.0 or newer (`orbit devices --help` shows `--all`). There a test
can also name its devices itself with `run_on:`, see FLOW_FORMAT.md; it then runs on each of them.

Without `--replicate`, one flow runs on one device only, however many are named. Any `-d` limits
the run to the named devices, so to mix Android and iOS, name every one of them.

## Measuring

`--perf` adds CPU, memory, data and frames, about once a second. `--video` films each flow.
`--save-log` (0.3.0 or newer) keeps the whole run in `<artifacts-dir>/runs/<time>-<name>/` and
prints the path: `run.json` for results and totals, `events.jsonl` for the timeline, and a picture
and the elements of the screen at each step in `<device>/<job>/steps/`. To find out why a step
failed, open its picture, search its `.elements.json`, and read `<device>/<job>/app.log` (the app's
own log; not on a real iPhone or iPad). In `events.jsonl`, `app_ended` tells of a crash with its
reason, `api_call` of an API call. The desktop app shows the same run under Analytics; there
"Save logs of each run" is a switch in Settings. `--target-fps 60` sets what counts as slow.

| | Android | iOS simulator | Real iPhone or iPad |
| --- | --- | --- | --- |
| Step times | yes | yes | yes |
| CPU, memory, possible leaks | yes | yes, but as fast as the Mac | no |
| Data in and out, totals | yes, unless the app shares its Android user id | yes | no |
| Frames, slow frames | yes | no | no |

Orbit cannot see single network calls by itself. An app shows them by writing one line in its log
for each: `ORBIT_NET {"method":"GET","url":"https://api.example.com/items","status":200,"ms":120}`
(also `sent`, `received`, `error`). [NETWORK_LINES.md](NETWORK_LINES.md) has the code for Flutter with Dio. A measure that could not be
taken is `null` in `report.json`, in the readings and in the totals; `perf.missing` says why.
Report it as "not measured", never as zero. `janky` counts slow frames: later than 1.5 periods of
the screen's rate, while the screen was moving. The numbers are the app's own processes, without
web view pages. CPU is a share of one core: over 100 % means more than one core.

## Without a device

`orbit run flows/ --mock app.yaml` runs against simulated phones (`--mock-devices 3` for three). The
app is described by its screens, each a saved uiautomator XML dump, and what leads from one to the
next:

```yaml
package: com.example.login
start: login
screens: { login: screens/login.xml, home: screens/home.xml }
transitions:
  - { from: login, tap: login, to: home, delay: 800ms }   # tap: the id of the element
```

This checks the flow's logic. It says nothing about the real app.

## Finding out why a run failed

Look in `orbit-artifacts/` (or `--artifacts-dir`), in this order:

1. The failed step and its message:
   ```sh
   jq -r '.results[] | select(.status!="passed") | .device, .message, (.steps[] | select(.status=="failed") | "\(.path) \(.label) \(.screenshot)")' orbit-artifacts/report.json
   ```
2. The screenshot it names, inside the artifacts folder. Open it: the element may be covered,
   still loading, or worded differently.
3. `orbit inspect -d <device>` with the app on that screen, for the selector that works now.

Then change the cause. A longer `timeout` helps only when the screenshot shows loading.

| Exit code | Meaning |
| --- | --- |
| 0 | all passed; with `--retries N` a later pass counts and is marked flaky |
| 1 | a test failed |
| 2 | wrong options or an invalid flow; nothing ran |
| 3 | a device problem, not the test |

| Symptom | Cause |
| --- | --- |
| Text is on screen but not found | The text differs or is split. Use `orbit inspect`, or `{ text: { contains: ... } }` |
| `tap` passed but the wrong thing happened | The same text is on screen more than once, perhaps in a title nobody can see. `orbit inspect` lists every match; use the `id` |
| Element cannot be found by any name | `orbit inspect --missing-labels` lists what the app's developers should label |
| `back` does the wrong thing on an iPad | In a split view it can tap the sidebar. Tap the button by name |
| `hide_keyboard` fails on iOS | Use `key: enter`, or tap outside the field |
| A retry fails at the login form | The app is still signed in. Wait for either screen, then sign in inside `if: { visible: { id: email } }` |
| `launch: { clear: true }` fails on a real iPhone | iOS does not allow it. Reinstall the app |
| A permission prompt blocks the test | Tap its button by text, with `optional: true` |

## CI

Install with the line above, then run
`orbit run flows/ --retries 1 --artifacts-dir out`. Upload `out/` even when tests fail:
`junit.xml` for the CI's test view, `report.html` for people, `report.json` for scripts.
`orbit run --json` prints live events, one JSON object a line.

## Reporting back

Say which devices ran, what passed, and the failed step with its message. Say what was not run or
not measured. `validate` passing means only that the file is well formed.
