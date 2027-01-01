# Orbit desktop

`orbit-desktop` shows a device's screen and turns what you do on it into flow steps. It writes
the same YAML file that `orbit run` executes; there is no separate project format.

```sh
cargo run --release -p orbit-desktop -- flows/login.yaml          # Android devices and iOS simulators
cargo run --release -p orbit-desktop -- --device <UDID> --no-android   # only this device
cargo run --release -p orbit-desktop -- --mock examples/mock/login-app/app.yaml --no-android
```

Supported: **macOS**, **Linux** (X11 and Wayland) and **Windows**. CI opens the app and runs its self-test on Linux and Windows;
it has been used by hand on macOS only.

## The window

```
┌ ●●● ◎ Orbit  (project › login.yaml)  (⌕ Search flows)  ◧ ⬓ ◨  (● iPad mini ▾)  (▶ Run Test) ▾ ┐
│ ⌂ Overview     ╭──────────────────────────────╮  [Interact│Inspect│Record]  ● 30 fps  ▯▯▯ ⧉    │
│ ▤ Tests        │ login.yaml ×   search.yaml × │  ╭────────────────────╮  ‹                      │
│ ▣ Devices   2  │  4 ✓ - launch         4.1 s  │  │                    │  ⌂                      │
│ ∿ Analytics 5  │  5 ✓ - tap: Username  1.6 s  │  │       device       │  ⏎                      │
│ ▾ ▰ my-app  ▾  │  6 ▸ - type: demo     0.4 s  │  │                    │  ⌨                      │
│   ▾ auth       ╰──────────────────────────────╯  │                    │  ⟳                      │
│     login.yaml ╭──────────────────────────────╮  │                    │                         │
│   ▸ checkout   │ Output │ Test Steps │ Results│  │                    │                         │
│ ⚙ Settings     ╰──────────────────────────────╯  ╰────────────────────╯                         │
└ ● Recording   status line ──────────────────────────────────────────────────────────────────────┘
```

The device uses the window's full height, and the preview is as wide as that needs. Fold what
you do not need: the sidebar with ⌘B (its icons stay), the bottom panel with ⌘J, the
properties with ⌥⌘B, or all three with the buttons in the top bar. Double-click the preview's edge
to let it fit the device again after dragging it.

Every gap between panels can be dragged; the sizes are kept for
the next start, and so is what is folded.

- **Sidebar:** Overview (start actions, recent projects, recent runs, the tools on this computer),
  Tests (the view above), [Devices](#devices), [Analytics](#analytics-7), then the
  project's files, and Settings at the bottom. It is the same on every page.
- **Top bar:** the project and file, a search box that filters the explorer (Enter opens the
  first match), the panel buttons, the device dropdown (its last item opens Devices) and Run Test (⌘R). The arrow next to it
  holds Run on all devices, Run only on the selected device, Run from a step, Show taps and scrolls, Open and Save.
- **Project files:** point at the project's name for New flow, New folder, Collapse all and
  Reload. The project folder as a tree of the folders that hold flows; click a
  folder to fold it. A project opens with its folders folded, except those around the open flow. Right-click a flow for Run Test, Open, New Flow, Duplicate, Rename,
  Copy Path, Show in Finder and Move to Trash (asked first, recoverable); right-click a folder
  or empty space for New Flow, New Folder, Collapse All. Rename happens in place (Enter
  keeps it, Escape cancels). The ▰ switcher opens another project folder or a recent one.
- **Editor:** tabs for open files; the YAML is edited like code: click, drag or double-click
  to select, arrows (⌥ by word, ⌘ to line/file ends), ⌘Z/⇧⌘Z, ⌘C/⌘X/⌘V, ⌘A, ⌘/ comment,
  Tab/⇧Tab indent, ⌥↑/⌥↓ move lines, ⇧⌘D duplicate, ⇧⌘K delete line, ⌘S save. Enter keeps
  the indentation and goes one level deeper after `key:`. The flow is checked as you type:
  problems get a dot on their line and the first one shows under the text. Changes are
  saved a moment after you stop typing. The gutter shows each step's last result; the step
  under the cursor is the one ▶ Run Step, Run from here, ↑, ↓ and ✕ act on.
- **Step times:** each step's line ends with the time it took; the running one is highlighted and
  counts up, and steps of five seconds or more are amber. After a run on two or more devices each
  device has its own column of times beside the code; a line that failed anywhere is marked. The
  table under it has a row for each device, and "Open in Analytics" shows the whole run.
- **Run from here** (⇧⌘R): when a step failed, the cursor goes to it. Fix it and go on from there,
  on the screen as it is: the app is not started again. Earlier `set` steps run again, since
  later steps may need their variables; `setup` and everything else before the step does not.
- **Suggestions** while typing: step names, options, the elements on the device's screen (as the
  recorder would name them), `${variables}`, keys and flow files. ↑ ↓ to choose, Enter or Tab to
  put it in, Escape to close, Ctrl+Space to ask on an empty line. They come from the flow format,
  the project and the screen; there is no AI, and nothing is sent anywhere. Text in a password
  field is never offered.
- **Live preview:** the device's screen as a live picture (iOS simulators up to 30 frames a
  second from the simulator's framebuffer); the element tree is read again when the picture
  changes, and before a click is recorded on a changed picture, so the selector always
  names what was clicked. The header shows the device and an always-visible fps badge
  ("paused Ns" when the picture is old). Next to the picture: Back, Home, Enter, Type text (opens
  a box under it), Hide keyboard, Refresh, Turn the screen and Screenshot (the visible
  screen, or the full page: Orbit scrolls down and joins the pictures; saved in the project's
  `screenshots` folder and copied). Turning is not recorded: flows have no step for it.
  **Record a video** films the device until you press it again; each video is its own file in the
  project's `recordings` folder. While recording a flow it also adds `start_video` and
  `stop_video`. **Record video** in the menu next to Run Test films every run, one file per flow:
  in the folder of the saved run, or in `recordings` when runs are not saved.
  Save a video before you quit Orbit, or it is lost. In **Interact**, clicks, long
  presses, drags, scrolls, your keyboard (⌘V pastes) and the buttons beside the picture use the
  device, and nothing is added to the flow; in Inspect those buttons are not recorded either.
  In **Inspect**, hovering outlines
  an element and clicking picks it; in **Record**, clicks, long presses and drags become
  steps and run at once, and after clicking a field you can type on your keyboard.
  Click and type as fast as you like: Orbit does everything in order, each after the one
  before it finished, and the status bar says how much is waiting.
- **Taps and scrolls of a run** are drawn over the picture: a ring where it taps, a trail where it
  swipes. `show_touches: false` in a flow turns that off for this file.
- **While a device starts** there is no picture yet: a phone with satellites circling it is shown,
  and what Orbit is doing when it takes longer. A small version turns next to short waiting texts
  (connecting, looking for devices, a setup step Orbit works on, steps running).
- **Own window** (⧉): the device moves to a window of its own. The pin keeps it above the main
  window; closing it, or Bring it back, returns the device to the main window.
- **Open files** come back: each project reopens the files that were open last time. A project never
  opened before shows the flow nearest its top folder; a new flow is empty only when there is none.
- **Side by side** (▯▯▯): every ready device with its picture, step and result. Choose the flows,
  and whether each runs on every device or they are split between the devices. Run on all devices
  opens this view.
- **Scrolling** with the wheel or trackpad over the phone scrolls the device: one scroll
  becomes one swipe once it stops (a fifth to 70% of the screen, clear of the edges), and in
  Record it is added as a step.
- **Clicks on the status bar or empty space** tap where you clicked (`tap: { point }`): an
  element covering more than half the screen (the app's root, which on iOS carries the
  app's name) is never used as the target, since tapping it taps its middle. Drags that
  start at a screen edge keep their exact points (`swipe: { from, to }`), so pulling down
  the notification shade or swiping up from the home bar replays as done.
- **Inspector** (the right panel, ⌥⌘B): the whole screen tree on top,
  the picked element below (suggested selector, ID, accessibility ID, hint, text, class, bounds,
  state; Tap, Copy selector, Assert visible); drag the line between them. Close the details with
  their ×, Escape (in the tree or in Inspect) or a second click on the picked row; with nothing
  picked or under the pointer, the tree takes the whole panel.
  - **Tree:** hover a row to outline it on the picture, click to pick it; a click on the picture
    (Inspect) opens the tree down to that element. Arrow keys move and fold, Escape clears the
    pick. Dots: green has an ID, blue only text or a label, grey nothing to find it by.
  - Chains of empty containers (Flutter has many) fold into one row, `Other ×7 (empty
    containers)`: double-click it to see each. Empty containers with nothing inside, and
    off-screen elements, are left out; the second switch shows everything.
  - **Filter** by ID, text, label, hint or class: matches stay with the elements above them.
  - **Outline all** (the first switch, or ◎ above the picture in Inspect) draws every element's
    box, coloured like the dots. Text on the picture with no box around it is not in the tree
    at all: the app gives it no semantics, so no tool can read it (VoiceOver neither).
  - **Missing labels:** what a person can tap or see (tappable, or a picture or text) with no
    ID and no label. Copy for developers gives the list with the fix for Android, iOS and
    Flutter (`Semantics(identifier: …, label: …)`). `orbit inspect --missing-labels` prints
    the same.
  - Copy the tree as text with the third switch; Refresh reads the screen again (it says when
    the picture changed since).
- **Device actions** (the sliders button beside the picture): open a link, set or clear a
  location, dark or light mode, send the app to the background for 5 s, install an app (a file
  or `.app` folder), uninstall the app in front. In Record each becomes a step; otherwise it is
  done at once. While typing a flow, the same steps come with a ready value
  (`set_location: { lat: 23.8103, lon: 90.4125 }`).
- **Performance** (the pulse button beside the picture): CPU, memory, data and frames of the app
  in front, read once a second, with a line for the last two minutes. Memory turns orange when
  it keeps growing. While it is open, Run Test measures too, and the findings (possible leaks
  in loops, slowest steps, steps that used the most memory or data, steps with slow frames) show under the
  charts and in Output. Every number is the tested app's own, all its processes together, never
  the whole phone's or Orbit's. CPU is a share of one core, so an app that keeps two cores busy
  shows 200 %. A measure the device cannot give shows "—" with the reason: frames on a
  simulator, for example.
- **Bottom panel:** Output, Test Steps, Results; click a line to
  pick it (shift-click or drag for more, ⌘A for all) and copy it with ⌘C or the button that shows
  on it; the copy button in the corner copies the whole tab; click the active tab (or ▾) to fold it.
- A real device that is not ready shows its setup checklist in place of the screen: what is done,
  the step to do now with its buttons, and what comes after (see docs/IOS.md).
- A device that was disconnected or turned off says "This device is not connected" and what to do,
  in place of its last picture; its buttons are off until it is back.
- Recording into a flow under `examples/` goes to a copy next to it; the example stays as it is.

In a narrow window the sidebar folds by itself and comes back with the room; ⌘B still opens it.
The Inspector does the same when it no longer fits beside the code and the device. Opened anyway, it
takes the place of the code until it is closed.
Nothing is cut off down to the smallest window (760 × 480): long texts wrap, less important words
become icons with a tooltip, and what does not fit scrolls. The bottom panel gives way in a short
window, so that some lines of the test stay in sight; it gets its height back with the room. `--selftest` checks this on the Tests
page and the side-by-side view.

### Devices

Every phone, simulator and emulator on this computer, also those that are off.

- **Start without window** or **Start with window** starts one; Cancel stops the start. A start gets
  3 minutes. Android Studio, the Simulator app and Device Hub are not needed.
- **Show window** opens a simulator's window. An emulator without a window has to restart to get
  one, so Orbit asks first, and offers it only for an emulator that Orbit started.
- **Turn off** asks first for a device that Orbit did not start. Quitting Orbit leaves devices on.
- **Use**, **Inspect** and the copy button (the device's ID) work on a device that is on.
- **The ticks** choose the devices of the next run, and are remembered for each project. Below the
  list: the same test on every device or the tests split between them, together or one by one, with
  or without a window for those that Orbit has to start, and whether Orbit turns those off again.
- **The same run by code** writes the choice as `run_on` for the test file, as an `orbit run`
  command, or as a file for `--devices`.

Run then says "Run on 2", and beside it who chose: "as ticked in Devices" or "as the test says".
A test with its own `run_on` ([FLOW_FORMAT.md](FLOW_FORMAT.md#the-devices-a-test-runs-on)) uses that,
whatever is ticked. Run only on the selected device, in the menu next to Run, ignores both.

### Analytics (⌘7)

The saved runs of the project, in the sidebar, and the open one beside them: its result, each
device's time, CPU and memory peak, slow frames and data, and what stands out. The tabs:

- **Timeline:** steps, frame times, CPU, memory and data on one time axis. Click a moment to see
  its readings ("–" while the app was not running) and the screen at that time, with a ring where
  Orbit touched it, and the elements of that screen.
- **Compare** (two or more devices): the time of each step on each device.
- **Steps**, and **Readings**, with the reason for what could not be measured.
- **Logs:** the app's own log and Orbit's lines, both or one of them, or only the problems.
- **Network:** data over time, the servers the app was connected to, and its API calls when
  [the app tells of them](NETWORK_LINES.md).

A crash, an app that stopped answering and a failed API call stand on the timeline and first in
what stands out. The app's log, servers and crashes are read on Android and on iOS simulators, not
on a real iPhone or iPad, and only for the app that the test is about.

The target (30, 60, 90 or 120 FPS, or the screen's own rate) decides which frames are slow. A run
without frame times, such as one on an iOS simulator, has no target to choose.
**Export** writes a `.zip`. **Keep** keeps a run that the next one would replace. **Delete** can be
undone for 10 seconds; then the run goes to the Trash. A run that was cut says "The run
did not finish" and shows what was recorded until then.

### Settings (⌘, or Ctrl+,)

Changes apply at once, and are kept in `desktop-look` in Orbit's settings folder
(`~/Library/Application Support/orbit`, `~/.config/orbit`, `%APPDATA%\orbit`).

- **Theme:** System, Dark or Light. **Accent colour:** seven. **Animations:** switches slide, or not.
- **Window material:** Liquid Glass (blur, light tint), Translucent (blur, stronger tint) or Solid.
  **Surface wash** makes the tint of the first two weaker or stronger. This is the system's window
  blur, not Apple's own Liquid Glass effect.
- **Editor:** theme (Match Orbit, Orbit Dark and Light, One Dark, Dracula, Solarized Dark and Light,
  High Contrast), solid background, font size 11 to 20. A theme that is dark in a light window, or
  the other way round, lets almost nothing through, so that its text stays readable.
- **Runs:** "Save logs of each run", for this project, on at first. Each run is a folder in
  `orbit-artifacts/runs` with its events, readings, pictures and reports (what is in it: `docs/CI.md`,
  Saved runs). Off: only the last run is there, and the next one replaces it. Single steps are not
  saved. The choice is kept in `runs-not-saved` in Orbit's settings folder. A saved run has pictures of
  the screen: passwords are taken out of the text, not out of the pictures.
- **Linux:** Orbit asks the desktop what it can do. With blur: all three. With transparency only:
  Translucent (a stronger tint, no blur) and Solid. Otherwise Solid.

### Passwords

Typing into a password field (marked as one, or named "password") is recorded as
`type: "${PASSWORD}"`, never as the text. The window keeps the value in memory for its own
runs. For `orbit run`, set it in the environment: `ORBIT_PASSWORD=… orbit run login.yaml`
(any `ORBIT_<NAME>` variable fills `${NAME}`), or `--env PASSWORD=…`.

## What it writes

Selectors are chosen in this order: unique `id`, unique text, unique description, text plus
`index`. When an element has none of these, the recorder writes a percentage `point` and
warns. Edits change only the lines of the affected step; comments, key order and blank lines
elsewhere in the file are kept exactly (property-tested with random edit sequences).

An untitled recording takes the app on screen as its `app:`. The first recorded action in an
empty flow adds `launch` and restarts the app instead, so that every recording replays from
the app's start screen; repeat the action on the fresh screen. Save asks for a path once; after
that every change is saved immediately.

## How it stays responsive

The window never waits for a device. Device calls run on a separate engine runtime (tokio,
4 threads) and report back when done, so a 2-second `uiautomator dump` does not freeze
anything. Measured with `--selftest` (a real window recording and running a flow on a
simulated phone, macOS arm64):

| Build | Renders | Render avg | Render max | Slowest input handler |
| --- | --- | --- | --- | --- |
| debug | 28 | 0.40 ms | 0.88 ms | 0.11 ms (hover hit-test) |
| release | 20 | 0.09 ms | 0.25 ms | < 0.01 ms |

### On a real device (Android 17 emulator, 2026-12-11)

`orbit-desktop --selftest-android` records `launch`, a tap on "Network & internet", `back`,
an assertion and `stop` in Settings, then runs the saved file. It passed 3 times in a row:

| Step (record + run on device + re-read screen) | Time |
| --- | --- |
| launch | 2.6–2.8 s |
| tap | 5.1–5.6 s |
| back | 2.1 s |
| assert | 3.9–4.1 s |
| full run of the saved 5-step flow | 5.0–5.6 s |
| UI render max during all of it | 0.34–0.63 ms |

Nearly all of that time is `uiautomator dump`; the window stays responsive throughout.
With the on-device agent the same self-test records a step in 0.4–1.1 s and replays the flow in about
2 s. Screens are read until two reads agree, since the agent also answers mid-transition.

A click that only brings the window to the front is ignored, so focusing the window never taps
the phone (an early self-test run recorded a stray tap this way before the fix).

### On an iOS simulator (iOS 27.2, 2026-12-11)

`orbit-desktop --selftest-ios --device <UDID>` records launch, a tap on General, back and an
assert in iOS Settings, then replays the file. 9 of 10 runs passed (launch 5–9 s including the
helper start, tap 2.3–3.2 s, replay 8–10 s); one replay tap errored after 1.1 s and did not
come back in 9 more runs. `--no-ios` hides simulators.

`orbit-desktop --selftest-power --device <UDID>` starts a simulator that is off from the Devices
page, uses it, turns it off and checks that it stays off. Passed on an iPad (A16) (2026-12-31); it
was ready after 65 s on a Mac that was short of memory.

## Limits

- The screen is a sequence of screenshots, not a video mirror. On Android a refresh takes as long
  as `uiautomator dump` (about 2 s on the test emulator). Live mirroring
  is planned.
- The text box takes typed characters, Backspace and Enter; there is no IME, cursor movement,
  or paste yet.
- Screens that `uiautomator` cannot read (they never go idle) show the picture only; recording
  needs the element tree.
- The self-test checks behaviour. For the look, `--selftest --pictures DIR` (built with
  `--features pictures`) saves pictures of the windows for a person to check.
- Side by side reads each device's picture about four times a second. It was tested with simulated
  devices only.

## Live touch and the moving picture

In **Interact**, clicks, drags and scrolling reach simulators and Android devices while they
happen: Orbit holds a finger on the screen that follows the mouse (`studio::finger`). Record still
gathers a scroll into one swipe, because a flow needs a step it can repeat, and so do real iPhones
and iPads and a simulator on its side. The element tree is read once the screen rests: each read
makes the app on the device pause. A simulator's picture comes as plain pixels, up to 60 a second.

## Shortcuts and saved files

Every action of the window has a key; **Settings › Keyboard shortcuts** lists them from the table
the window itself uses (`studio::shortcuts`). On Windows and Linux, Ctrl takes the place of ⌘.
In the Output panel, a click on a saved picture or video opens it, and **Show in folder** shows
where it is. Only files Orbit saved in this session are links.

## The command line

**Settings › Command line** shows whether the `orbit` command is installed and which version.
**Install** or **Update** puts the copy that comes with the app in place: over the one found when
that folder is the person's, else in `~/.local/bin` (Windows: `%LOCALAPPDATA%\Programs\Orbit`),
and on PATH (a line marked "added by the Orbit installer" in the shell's start file; on Windows
the user's PATH). The card also shows the one-line installer, `packaging/install/install.sh` and
`install.ps1`, which every release carries; `orbit update` runs it.
**Uninstall** (or `orbit uninstall`) removes the program and the PATH line again.

## About

The About page is `apps/desktop/assets/about.md`: headings (`#`, `##`), paragraphs and list items,
and links written `- [label](https://…)`, shown with a GitHub, LinkedIn or web icon. `{version}`
becomes the app's version. Edit the file and build again to change the page.
