# Troubleshooting

Start with `orbit doctor`: it checks adb, every device, and whether the on-device agent runs,
and says how to fix what it finds.

## adb is not found

Orbit looks for adb in this order: `ORBIT_ADB` (a full path), `PATH`, `ANDROID_HOME` /
`ANDROID_SDK_ROOT` + `platform-tools`, then the Android Studio default folders:

| OS | Default folder |
| --- | --- |
| macOS | `~/Library/Android/sdk/platform-tools` |
| Linux | `~/Android/Sdk/platform-tools` |
| Windows | `%LOCALAPPDATA%\Android\Sdk\platform-tools` (`adb.exe`) |

Without Android Studio, install "platform-tools" from developer.android.com, or a package
(`apt install adb`, `brew install android-platform-tools`, `scoop install adb`).

## A phone is connected but not listed (or listed as `unauthorized`)

- Turn on Developer options and USB debugging on the phone, plug it in, and accept the "Allow USB
  debugging?" prompt. `unauthorized` means that prompt is still waiting.
- **Linux:** your user needs permission for the USB device. Install the distribution's udev rules
  (`apt install android-sdk-platform-tools-common` on Debian/Ubuntu, `android-udev` on Arch) and
  add yourself to the `plugdev` group, then unplug and replug. Then `adb kill-server` once.
- **Windows:** most phones need the maker's USB driver (Google phones: "Google USB Driver" from
  the SDK Manager). If Device Manager shows the phone with a warning sign, the driver is missing.
- Emulators appear on their own; if one is missing, `adb kill-server` and try again.

## Runs are slow, or `orbit doctor` says the agent is not used

The agent makes screen reads take milliseconds instead of about 2 s. If it cannot start, Orbit
falls back to `uiautomator dump` and says why in `orbit doctor`. `ORBIT_ANDROID_AGENT=0` turns it
off on purpose. Typing characters outside ASCII needs the agent.

## A step failed

The report (`orbit-artifacts/report.html`) has the error, a screenshot of the failure, and, for
missing elements, the closest elements that were on screen. `orbit inspect` prints the current
screen with a working selector for each element.

## iOS simulator steps are slow or time out

- The first `launch` in a run starts the XCTest helper (10–17 s) and the first screen read takes
  5–15 s; later reads take about 0.1 s. Give the first step after `launch` a longer `timeout`
  on a slow Mac.
- `ORBIT_IOS_TRACE=1 orbit run … -d <UDID>` prints each helper request and how long it took.
- The helper is rebuilt when Xcode changes. Delete `~/Library/Caches/orbit/ios-runner` to force
  a rebuild; build errors from `xcodebuild` are shown in full.
- A simulator is used only when named with `-d`; `orbit devices` lists the booted ones.

## Windows notes

- Orbit runs adb with no console window. The adb server is started once with no pipes attached
  (a server started from a command whose output is read can keep that pipe open).
- Cancel (Ctrl-C) stops the adb commands Orbit started. adb commands start no other processes
  of Orbit's, so no process tree is left behind; the adb server keeps running on purpose, as it
  does for Android Studio.

## An iPhone or iPad is listed but shows no screen

Select it in the desktop app, or run `orbit doctor`: both show which setup step is missing
(docs/IOS.md lists them all). With a free Apple account the helper's
signing ends after about a week: Orbit then builds it again (about a minute), and the device may
ask for trust again.
