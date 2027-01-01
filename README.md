<p align="center"><img src="docs/assets/icon.svg" width="104" alt="Orbit icon"></p>
<h1 align="center">Orbit</h1>
<p align="center"><b>Record a phone test by using the app. Run it anywhere.</b><br>
Mobile test automation for Android and iOS, with a desktop app and a command-line tool, written in Rust.</p>

<p align="center"><img src="docs/assets/demo.gif" width="900" alt="Orbit records a purchase in a demo shop, then runs the recorded test"></p>

<p align="center"><a href="#try-it-without-a-phone">Try it</a> · <a href="#install">Install</a> · <a href="#test-your-own-app">Test your app</a> · <a href="#run-it-in-ci">CI</a> · <a href="#documentation">Docs</a></p>

Click through your app once. Orbit writes each tap, word and check as a readable step, and plays
them back on your phones, emulators and simulators.

```yaml
name: Buy two lamps
app: com.example.shop
steps:
  - launch
  - tap: "Sign in"
  - tap: "Arc Lamp"
  - tap: "Add to cart"
  - assert: { visible: "$129.00", timeout: 5s }
```

## Why Orbit

- **Tests you can read.** A test is a short YAML file. Review it in a pull request like any other change.
- **Record instead of write.** Use the app; the steps appear as you go. Passwords are saved as `${PASSWORD}`, never as text.
- **No sleeps.** Every step waits until its element is there and the screen has stopped moving.
- **One format for Android and iOS.** Phones, emulators, iOS simulators, iPhones and iPads.
- **Many devices at once.** Run every test on every device, or split the tests between them, together or one by one.
- **Starts your simulators and emulators.** With their window, or without one, and turns them off after the run.
- **See what the app did.** Keep a run and open it in Analytics: each step on every device, pictures, CPU, memory, data,
  slow frames, the app's own log, crashes and servers. What could not be measured is said, never guessed.
- **Claude can write the tests.** Copy [`skills/orbit`](skills/orbit) into `.claude/skills` of your project.
- **Ready for CI.** One small program (about 3 MB), clear exit codes, and JSON, JUnit and HTML reports.
- **Try it with no phone.** A simulated phone is built in, so you can learn and develop without a device.
- **Private.** Your tests and screens stay on your computer; there is no account and no cloud.

## The same app on every system

| macOS | Windows | Linux |
| :-: | :-: | :-: |
| ![Orbit on macOS](docs/assets/tests-light.png) | ![Orbit on Windows](docs/assets/windows.png) | ![Orbit on Linux](docs/assets/linux.png) |

<table>
<tr><td width="50%"><img src="docs/assets/tests-dark.png" alt="Tests, dark theme"><br><b>Tests</b>: editor, live device and results together</td>
<td><img src="docs/assets/devices-light.png" alt="Device Manager"><br><b>Devices</b>: everything connected, with setup help</td></tr>
<tr><td><img src="docs/assets/settings-material.png" alt="Appearance settings"><br><b>Appearance</b>: light or dark, accent colour, glass or solid</td>
<td><img src="docs/assets/settings-editor.png" alt="Editor settings"><br><b>Editor</b>: its own themes, font and size</td></tr>
</table>

## How it works

```mermaid
flowchart LR
  A[Connect a phone<br>or use the simulated one] --> B[Press Record<br>and use your app]
  B --> C[Orbit writes<br>the YAML test]
  C --> D[Run Test<br>in the desktop app]
  C --> E[orbit run<br>in the terminal or CI]
  D --> F[Results, times<br>and screenshots]
  E --> F
```

## Install

Get the file for your system from the **[latest release](https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest)**:

| System | Desktop app | Only the `orbit` command (servers, CI) |
| --- | --- | --- |
| macOS, Apple chip | `orbit-…-macos-arm64.dmg` | `orbit-cli-…-macos-arm64.tar.gz` |
| macOS, Intel | `orbit-…-macos-intel.dmg` | `orbit-cli-…-macos-intel.tar.gz` |
| Windows | `orbit-…-windows-x64-setup.exe` | `orbit-cli-…-windows-x64.zip` |
| Linux | `orbit-…-linux-x64.tar.gz` (or `arm64`) | `orbit-cli-…-linux-x64.tar.gz` (or `arm64`) |

- **macOS:** open the file and drag **Orbit** to **Applications**. Open it once, choose **Done**, then go to
  **System Settings › Privacy & Security** and choose **Open Anyway**.
- **Windows:** open the installer and follow it. If a blue notice appears, choose **More info › Run anyway**.
- **Linux:** unpack the file and run `./install.sh`. Orbit is then in your apps.

<p align="center"><img src="docs/assets/install-windows.png" width="440" alt="The Windows installer"></p>

Only the `orbit` command, in one line:

```sh
# macOS and Linux
curl -fsSL https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest/download/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://github.com/Muhammad-Sharif-Ullah/orbit-mobile/releases/latest/download/install.ps1 | iex
```

Later, `orbit update` gets the newest version.

Your system asks for permission because Orbit is not signed with a paid developer certificate yet.
`SHA256SUMS` on the release page lets you check your download. The `.zip` files hold the desktop app, the `orbit`
command and the demo shop without an installer.

For Android, also install [Android platform tools](https://developer.android.com/tools/releases/platform-tools) (`adb`).
For iOS you need a Mac with Xcode. `orbit doctor` checks all of it and says how to fix what is missing.

<details><summary><b>Build it from source instead</b></summary>

Install [Rust](https://rustup.rs) first, then what your system needs:

**macOS:** Xcode from the App Store, opened once. Newer versions keep the graphics compiler apart; get it with
`xcodebuild -downloadComponent MetalToolchain`, or add `--features gpui_platform/runtime_shaders` to the last command.

**Windows:** [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with **Desktop development with C++**.

**Linux (Ubuntu, Debian):**

```sh
sudo apt-get install -y build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev \
  libvulkan-dev mesa-vulkan-drivers
```

Then, on any system:

```sh
git clone https://github.com/Muhammad-Sharif-Ullah/orbit-mobile.git
cd orbit-mobile
cargo install --locked --path crates/cli       # the `orbit` command
cargo install --locked --path apps/desktop     # the desktop app, `orbit-desktop`
```
</details>

## Try it without a phone

Get the `.zip` (Linux: `.tar.gz`) with the demo shop from the release, unpack it, and in a terminal go to its folder:

```sh
./Orbit.app/Contents/MacOS/orbit-desktop examples/shop/buy-two-lamps.yaml --mock examples/mock/shop-app/app.yaml   # macOS
.\orbit-desktop.exe examples/shop/buy-two-lamps.yaml --mock examples/mock/shop-app/app.yaml                        # Windows
./orbit-desktop examples/shop/buy-two-lamps.yaml --mock examples/mock/shop-app/app.yaml                            # Linux
```

Press **Run Test** (<kbd>⌘R</kbd>, or <kbd>Ctrl R</kbd> on Windows and Linux). To record your own, choose
**New Flow**, press the red **Record** button and click on the phone.

The same test without a window (on Windows write `.\orbit`):

```sh
./orbit run examples/shop --mock examples/mock/shop-app/app.yaml
```

## Test your own app

1. **Connect a device.** Android: turn on USB debugging, or start an emulator. iOS: start a simulator, or
   connect an iPhone; Orbit shows the setup steps that are left.
2. **Check it:** `orbit doctor`, then `orbit devices`.
3. **Record:** start `orbit-desktop`, choose your device, open your app on it, choose **New Flow** and press **Record**.
4. **Run:** press **Run Test**, or in the terminal:

```sh
orbit run tests/login.yaml                        # on the connected device
orbit run tests/login.yaml --env PASSWORD=secret  # fill in a value the test asks for
orbit inspect                                     # what is on the screen, and how to name it in a test
orbit run tests/login.yaml --perf                 # also CPU, memory, data and janky frames
orbit run tests/login.yaml --save-log             # keep the whole run, to open in Analytics
orbit devices --all                               # also simulators and emulators that are off
orbit run tests/login.yaml -d Pixel_9a --start hidden --stop-after   # start one without a window, then turn it off
```

## Run it in CI

`orbit run` ends with `0` when all tests passed, `1` when a test failed, `2` for a mistake in the setup and `3`
for a device problem. A ready GitHub Actions file, which downloads Orbit by itself, is in
[`templates/github-actions/orbit.yml`](templates/github-actions/orbit.yml); details are in [Running in CI](docs/CI.md).

## What works today

| | macOS | Windows | Linux |
| --- | :-: | :-: | :-: |
| Command line, Android | ✅ | ✅ | ✅ |
| Desktop app | ✅ | ✅ ¹ | ✅ ¹ |
| iOS simulators | ✅ | – | – |
| iPhone and iPad | 🧪 ² | – | – |
| See-through window | ✅ | ✅ ¹ | where the desktop supports blur |

¹ Checked by automatic tests that open the real app with a simulated phone; not yet used by hand with a real one.<br>
² Early: Orbit guides you through the setup (cable, and an Apple ID in Xcode), and a whole login test passes on a real iPad. A real iPhone is not confirmed yet.

Orbit is young (version 0.3) and the test format may still grow. Bug reports are welcome.

## Documentation

[Desktop app](docs/DESKTOP.md) · [Test format](docs/FLOW_FORMAT.md) · [Finding elements](docs/SELECTORS.md) · [Servers and API calls](docs/NETWORK_LINES.md) ·
[iOS](docs/IOS.md) · [CI](docs/CI.md) · [What Orbit promises](docs/ROBUSTNESS.md) · [Troubleshooting](docs/TROUBLESHOOTING.md)

## Develop

```sh
cargo test                                                # no phone needed
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p orbit-desktop -- --selftest                  # opens the app and tests it
```

## License

[MIT](LICENSE). Third-party parts are listed in [NOTICE](NOTICE). Orbit is not affiliated with Expo or any other
product named Orbit.
