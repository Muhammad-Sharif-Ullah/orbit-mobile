# Orbit on-device agent (Android)

A small Java program that runs on the phone through `app_process`. It is not an APK, so nothing
gets installed and no permission dialogs appear. The host pushes `orbit-agent.jar` to
`/data/local/tmp`, starts it over `adb shell`, and talks to it through `adb forward` to an
abstract local socket. When the host's `adb shell` ends, the phone ends the agent too. That
was checked on an Android 17 emulator.

Why it exists: `uiautomator dump` starts a new process for every screen read (about 2 s) and
fails on screens that never go idle. The agent stays connected to UiAutomation, so a read takes
15–70 ms.

Build it with a JDK and the Android SDK (platform `android-35`, build-tools `35.0.0`):

```sh
cargo run -p xtask -- build-agent          # writes crates/android-driver/agent/orbit-agent.jar
cargo run -p xtask -- build-agent --check  # CI: fail if the committed jar is stale
```

The build runs twice and checks that both jars are byte-identical. The jar is committed, so
building Orbit itself needs no Java.

The protocol is described at the top of `src/dev/orbit/agent/Agent.java`. `Pictures.java` is a second
program in the same jar, for the live screen of the desktop app: it mirrors the screen and never
waits for a step.
