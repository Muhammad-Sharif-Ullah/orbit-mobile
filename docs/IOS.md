# iOS simulators and devices

Orbit runs the same flows on booted iOS simulators and on connected iPhones and iPads (macOS
with Xcode; devices need iOS 17+ and Xcode 15+).

```sh
orbit devices start "iPhone 18 Pro"          # without a window; --window for one
orbit devices                                # booted simulators are listed with platform ios
orbit inspect -d <UDID>                      # what is on screen, with a selector per element
orbit run examples/ios/settings.yaml -d <UDID> -v
orbit run flows/ -d <UDID1> -d <UDID2>       # several simulators in parallel
orbit devices stop "iPhone 18 Pro"
orbit-desktop                                # booted simulators appear in the device list
```

The first use after a start takes longer: Orbit's helper has to start on the simulator (about half
a minute). Orbit counts that as starting, not as test time.

A simulator or device is used only when it is named with `-d` or in `run_on` (UDID or name), so one you have
open for other work is never picked by accident.

## Real iPhones and iPads

Any iPhone or iPad with iOS 17 or newer works. Connect it and select it in the desktop app: until
it is ready, a checklist shows in place of its screen, and its steps tick by themselves.
`orbit doctor` prints the same list.

| Step | What to do |
| --- | --- |
| Connected and paired | Cable, unlock, tap "Trust This Computer" |
| Developer Mode on | Settings > Privacy & Security > Developer Mode (the device restarts) |
| Choose who signs Orbit's helper | Sign in to Xcode (Settings > Accounts; a free account works). With several teams, pick one: it is remembered in `~/Library/Application Support/orbit/ios-team` for the CLI too. `ORBIT_IOS_TEAM=<team id>` overrides it |
| Install the helper | Nothing: Orbit builds and installs it (about a minute the first time) |
| Trust the developer on the device | Settings > General > VPN & Device Management > your Apple Development account > Trust. Asked only if the device refuses the helper |

iOS does not say whether a developer is trusted, so the last step is ticked only once the helper
has answered. `orbit run` never picks a device that is not ready; naming one with `-d` says which
step is missing.

On a device the helper listens on the device's CoreDevice tunnel address, which only the Mac it
is connected to can reach. Apps are started and stopped through the helper (`XCUIApplication`),
screenshots come from the helper, and `devicectl` checks which apps are installed. Not available
on devices: `launch: { clear: true }` (iOS does not allow clearing another app's data; reinstall
it instead) and `permissions:` at launch (answer the prompt in the flow).

## How it works

- `xcrun simctl` launches and stops apps, takes screenshots, grants and revokes permissions,
  and clears app data (empties the data container's Documents, Library and tmp).
- Screen reads, taps, swipes, typing and keys go through a small XCTest UI-test helper
  (`agent-ios/`). It serves HTTP on `127.0.0.1:<port>`; simulators share the Mac's network, so
  no forwarding is needed. Its tree is converted to the same element model as Android, with
  XCUITest types as classes (`Button`, `StaticText`, `TextField`, `SearchField`, …),
  `identifier` as `id`, and `label` as `text`. Text fields are the exception: their typed
  `value` is the `text` and their `label` (the placeholder, such as "Search") is the `desc`,
  so `tap: { desc: Search }` finds a search field.
- The helper is built once per Xcode version and helper source into
  `~/Library/Caches/orbit/ios-runner/<hash>` (about 11 s, about 120 MB). Older builds are
  removed. It is started on the first `launch` (about 10–17 s), and ends on `/quit`, when Orbit
  exits, or by itself after 300 s without requests (if Orbit was killed outright).
- Coordinates are points, not pixels.

## System alerts

Permission prompts ("Allow “Maps” to use your location?") belong to SpringBoard, not the app.
The helper adds the alert on top of the app's tree, so a flow answers it like any button:

```yaml
- assert: { visible: { text: { contains: "location" } } }
- tap: "Allow While Using App"
```

After a login iOS may ask "Save Password?". That prompt comes from another system process, and the
helper adds it the same way. It does not always appear, so answer it with an optional step:

```yaml
- tap: Not Now
  optional: true
  timeout: 15s
```

When a step cannot find its element while an alert is showing, the error names the alert. On
simulators `launch: { permissions: grant }` avoids most prompts. See
`examples/ios/permission-prompt.yaml`.

## Keys

`home`, `back` (taps the navigation bar's back button; iOS has no back key), `enter` and
`delete` work. Other keys fail with "has no iOS equivalent".

## Measured (Xcode 27.2, iOS 27.2 simulator, Apple silicon, 2026-12-11)

| | |
| --- | --- |
| Helper start | 10–17 s the first time in a run |
| Screen read | p50 100 ms (70–140 ms); the helper starts during `launch`, so the first step after it is not slowed |
| `examples/ios/settings.yaml` | passes, 16–27 s per run; 2 simulators at once 35–37 s |
| Desktop `--selftest-ios` | 9 of 10 runs passed (one tap errored after 1.1 s, not reproduced) |

## Limits

- `hide_keyboard` is not supported while the keyboard is up (iOS has no generic way); tap
  outside the field or press `enter`.
- On a simulator, `launch` passes `-UIAnimationDragCoefficient 0.1`, so UIKit pages slide in ten
  times faster. Apps that draw their own animations (Flutter) are not affected. To keep the normal
  speed: `launch: { args: { UIAnimationDragCoefficient: 1 } }`.
- No settled-screen signal from the helper: the runner compares two reads instead, which adds
  about one read (100 ms) per step. A screen confirmed less than 100 ms ago is not read again by
  the next step.
- While the desktop app is open it keeps the helper of every running simulator ready, so a first
  run does not wait for its start. Each takes about 115 MB, so the ones not in use are left to end
  when macOS reports that memory is short. Two Orbits (app and CLI) that need the same helper at once
  share one start.
- Real devices: a whole login test passes on a real iPad. A real iPhone is not confirmed yet, and
  CPU and memory are not measured on real devices.
- `back` on an iPad can tap the wrong button in a split view.

## Background on real devices (research, 2026-12-11)

Sources: [Appium XCUITest real-device configuration](https://appium.github.io/appium-xcuitest-driver/9.3/preparation/real-device-config),
[Appium: run a preinstalled WebDriverAgent](https://appium.github.io/appium-xcuitest-driver/11.4/guides/run-preinstalled-wda/),
[Apple: interacting with devices using the command line](https://developer.apple.com/documentation/xcode/interacting-with-devices-using-the-command-line).

## Video

`orbit run --video`, `start_video` and the app's video button work on both kinds of device:

- **Simulator:** `simctl io recordVideo`. It stores a picture only when the screen changes, and a
  turned screen is filmed upright.
- **Real iPhone or iPad:** there is no recorder Orbit can start, so the helper joins its own
  pictures into an MP4: up to 20 a second (15 measured on an iPad Pro), at most 1280 pixels wide or high. Steps can take
  slightly longer meanwhile. A video started with the app's button ends when a test run on that
  device ends, because the helper ends with it; what was filmed until then is kept.

## Speed: XCTest's wait for an idle app

Before every read of the screen and every touch, XCTest waits until the app is idle. An app that
keeps drawing (Flutter, spinners, animated banners) is never idle, so each call waited about 3 s.
The helper switches that wait off (private XCTest methods, as WebDriverAgent does); Orbit checks
itself that the screen has settled. Set `ORBIT_IOS_WAIT_IDLE=1` to keep Apple's wait. If a later
Xcode renames the methods, the helper changes nothing and is only slower.
