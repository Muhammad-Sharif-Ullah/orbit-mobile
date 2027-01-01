# Flow format reference (version 1)

A flow is one YAML file. Editors get autocompletion from `schema/flow.v1.json`
(or `orbit schema > flow.schema.json`). For VS Code with the YAML extension:

```json
{ "yaml.schemas": { "./schema/flow.v1.json": ["flows/**/*.yaml"] } }
```

`orbit validate <file|dir>` checks everything below without a device and reports
`file:line:col` with a fix hint.

## Top level

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `version` | `1` | `1` | Format version. Other values are rejected. |
| `name` | string | file name | Shown in reports. |
| `app` | string or `{ android, ios }` | none | Package / bundle id used by `launch`, `stop`, `clear_data`. |
| `platform` | `android`, `ios`, `any` | `any` | Devices this flow may run on. |
| `tags` | list | `[]` | Selected with `orbit run --tags`. |
| `env` | map | `{}` | Default variables; `--env K=V` overrides them. |
| `data` | CSV path or list of maps | none | Run once per row; columns are `${row.NAME}`. |
| `needs` | list | `[]` | Resource locks: flows sharing a name never run at the same time. |
| `run_on` | device names or a map | none | The devices this test runs on, see [below](#the-devices-a-test-runs-on). |
| `timeout` | duration | `10m` | Whole-flow limit. |
| `defaults` | `{ timeout, retries }` | `10s`, `0` | Per-step defaults. |
| `setup` / `steps` / `teardown` | step lists | | `teardown` always runs, even after a failure or cancel. |

Durations: `500ms`, `10s`, `1.5s`, `5m`, `1h`, or a bare number of milliseconds.

## Steps

Each list item is a step. A few steps can be written bare (`- launch`); the rest are
`- name: value`. Any step may also carry:

| Option | Meaning |
| --- | --- |
| `timeout` | How long to wait for the step's element (overrides `defaults.timeout`). |
| `retries` | Retry the step this many times before failing it. |
| `optional: true` | A failure becomes a warning and the flow continues. |
| `when: <condition>` | Skip the step unless the condition holds. |
| `label` | Name shown in reports. |

| Step | Value | Example |
| --- | --- | --- |
| `launch` | none, app id, or `{ app, clear, stop, permissions: grant\|deny\|keep, args }` | `- launch: { clear: true }` |
| `stop`, `clear_data` | none or app id | `- stop` |
| `tap`, `double_tap` | selector | `- tap: { id: login }` |
| `long_press` | selector, optionally with `hold` | `- long_press: { text: Item, hold: 2s }` |
| `type` | text or `{ text, into: selector, clear }` | `- type: "${row.email}"` |
| `erase` | number of characters (default 50; bare `- erase` clears a field) | `- erase: 10` |
| `key` | `back home enter tab delete space escape menu app_switch search up down left right volume_up volume_down power` | `- key: enter` |
| `back`, `home`, `hide_keyboard` | none | `- back` |
| `swipe` | `up\|down\|left\|right` or `{ direction, from, to, on, duration }` | `- swipe: { from: "50%, 80%", to: "50%, 20%" }` |
| `scroll_until` | selector or `{ visible, direction, max }` | `- scroll_until: { visible: Settings, max: 5 }` |
| `wait` | `{ visible: sel }`, `{ gone: sel }`, `settle`, or a duration (warns) | `- wait: { gone: { class: ProgressBar } }` |
| `assert` | selector, or one of `visible not_visible enabled disabled checked unchecked expr`, or `text: { <selector>, equals\|matches }`; plus `message`, `timeout` | `- assert: { visible: Home, timeout: 5s }` |
| `if` | condition, with `then:` and optional `else:` lists | see below |
| `repeat` | `{ times \| while \| until, max, steps }` | `- repeat: { times: 3, steps: [ { swipe: up } ] }` |
| `for_each` | `{ in: list or expression, as, steps }` | `- for_each: { in: [a, b], as: x, steps: [...] }` |
| `run` | path or `{ file, env }`, relative to this file | `- run: subflows/logout.yaml` |
| `set` | map of variables | `- set: { count: "${count + 1}" }` |
| `script` | rhai source; top-level assignments become variables | `- script: "let total = price * qty;"` |
| `screenshot` | none or a name | `- screenshot: cart` |
| `start_video` | none or a name: film from here on, into its own file | `- start_video: checkout` |
| `stop_video` | none: save the video (the end of the flow does it too) | `- stop_video` |
| `fail`, `log` | text | `- fail: "unexpected screen"` |
| `open_link` | a web or deep link, opened as if tapped elsewhere | `- open_link: "myapp://orders/42"` |
| `set_location` | `{ lat, lon }`, `"lat, lon"`, or `off` for the real location again | `- set_location: { lat: 23.8103, lon: 90.4125 }` |
| `appearance` | `dark` or `light` | `- appearance: dark` |
| `background` | a duration (default 3s): leave the app, then bring it back as it was | `- background: 10s` |
| `install` | a file, or `{ android: <.apk>, ios: <.app or .ipa> }`, relative to this file | `- install: { android: build/app.apk, ios: build/App.app }` |
| `uninstall` | none (the flow's app) or an app id | `- uninstall` |

**Starting from a clean app.** `launch: { clear: true }` deletes the app's data before it starts,
and the app asks for its permissions again. Add `permissions: grant` or `permissions: deny` to
answer them beforehand. `clear_data` only deletes the data. Notes:

- iOS simulators: notifications are not among the permissions that can be reset, granted or denied.
- Real iPhones: an app's data cannot be deleted; install the app again.
- Nothing is deleted while another Orbit runs a test on the device (on Android: while it is
  connected to it). The step fails and says which process it is.

**Loading screens.** A touch waits, within the step's `timeout`, while a loading sign (a turning
ring, `Loading`, `Please wait`) is in front of the element. If the sign stays, the step touches
the element anyway and says so in the log.

### Device controls

The last six steps work on Android 12 and later (emulator and phone) and on iOS simulators and
devices with iOS 17 or later; `set_location` needs iOS 16.4 on the device. Orbit gives the real
location back at the end of a run. `install` of an `.ipa` is for real iPhones; a simulator takes
the `.app` folder. Wi-Fi and mobile data on or off are not steps: iOS has no way to switch them
from a test, so a flow using them could not run on both. Turn them off by hand, or test the
app's offline screen with a server that does not answer.

```yaml
- if: { visible: "Welcome" }
  then:
    - tap: { id: continue }
  else:
    - fail: "login screen missing"
```

## The devices a test runs on

A test can name its devices. It then runs on **each** of them:

```yaml
run_on: [iPhone 18 Pro, Pixel_9a]
```

The long form also says how. Every key may be left out:

```yaml
run_on:
  devices: [iPhone 18 Pro, Pixel_9a]
  order: one-by-one    # together (default): all at once; one-by-one: one after the other
  start: hidden        # start devices that are off: hidden = no window, window = with one
  stop_after: true     # turn off the devices that were started for the run (default false)
```

- A name is a simulator's name or UDID, an emulator's AVD name, or a phone's serial. Upper and
  lower case, spaces and `_` make no difference. `orbit devices --all` lists them.
- A device that is already on is used as it is and stays on.
- Without `start`, a named device that is off is an error on the command line. The desktop app
  starts it without a window, unless something else is chosen on its Devices page.
- Who decides, key by key: the command line, a `--devices` file, this block, then the choice made
  in the desktop app. `-d` replaces only the devices.
- Several tests started together share one set of devices. If two of them have different `run_on`
  blocks, Orbit asks you to run them separately or to pass `-d`.
- In a flow that another flow runs (`run:`), the block is ignored. With `--mock` only `order` counts.
- `one-by-one` needs the least memory: with `stop_after` only one device is on at a time.

The same choices on the command line: `-d`, `--order`, `--start`, `--stop-after`, `--same-test`.
Or in a file of their own, for `orbit run flows/ --devices devices.yaml`:

```yaml
version: 1
devices: [iPhone 18 Pro, Pixel_9a]
same_test: true      # every test on every device; default false: they are shared out
order: together
start: hidden
stop_after: true
```

## The pointer on the live preview

While a flow runs in the desktop app, its taps, long presses and swipes are drawn over the live
screen. Turn that off for one file with a line at the top level (leaving it out means on):

```yaml
show_touches: false
```

It changes only what the desktop app draws. The device gets the same touches either way.

## Conditions

A string means "this text or description is visible". A mapping may combine these
(all must hold): `visible`, `not_visible`, `platform: android|ios`, `device: real|virtual`,
`env: { K: V }`, `expr: "<expression>"`, `all: [...]`, `any: [...]`, `not: <condition>`.

`device` tells a phone or tablet in your hand (`real`) from an emulator or simulator (`virtual`):

```yaml
- run: subflows/camera.yaml
  when: { device: real }
- if: { platform: ios, device: real }   # a real iPhone cannot clear an app's data
  then: [ launch ]
  else: [ { launch: { clear: true } } ]
```

Conditions look at the screen **once**, after it has settled; they do not wait for an element
to appear. That keeps `if`/`when` fast in the common case where the element is absent. If the
screen is still loading, wait for the outcome first:

```yaml
- tap: { id: login }
- wait: { gone: { id: login } }   # the request finished, one way or the other
- if: { visible: Home }
  then: [ { log: signed in } ]
  else: [ { fail: "sign-in failed" } ]
```

## Variables and expressions

`${name}` looks up flow variables (`set`, `for_each`, `script`), then the data row, then env.

Values for `${NAME}` come from, strongest first: `--env NAME=…`, shell variables `ORBIT_NAME`,
a `.env` file, then the flow's own `env:`. The `.env` file is looked for next to the flow and in
up to four folders above it; the nearest one is used. Lines are `NAME=value` (`#` comments,
`export ` and quotes allowed). Keep passwords there, never in flows, and keep `.env` out of git.
Namespaces make it explicit: `${vars.x}`, `${row.email}`, `${env.USER}`. Write `$${` for a
literal `${`.

Anything that is not a plain name is a [rhai](https://rhai.rs) expression: `${count + 1}`,
`expr: "platform == \"android\" && count > 2"`. Expressions run in a sandbox: no file system,
no network, no modules, and a limit of 200,000 operations.

## Selectors

See [SELECTORS.md](SELECTORS.md).

## Sub-flows and discovery

`orbit run <dir>` runs every `*.yaml` under the directory, except files whose name starts
with `_` and files inside a `subflows/` or `_*/` directory. Those are sub-flows, reached with
`run:`. A sub-flow sees its caller's variables and row; `run: { env: {...} }` adds more.
Cycles are reported by `validate`.

## Versioning

`version` is an integer. A future version N will read version N−1 files through a migration,
and `orbit migrate` will rewrite them. Unknown versions are rejected with a message naming the
supported one.
