# Running Orbit in CI

`orbit run` is made for CI: no prompts, meaningful exit codes, machine-readable reports, and
sharding across machines.

## Exit codes

| Code | Meaning | Typical CI reaction |
| --- | --- | --- |
| 0 | every flow passed (flaky passes and skipped flows included) | green |
| 1 | at least one flow failed | red: a test or the app is broken |
| 2 | usage or configuration error (bad flags, invalid flow files); nothing was run | red: fix the pipeline |
| 3 | device or infrastructure error only (disconnected, adb died, cancelled) | retry the job |

## Reports

Written to `--artifacts-dir` (default `orbit-artifacts/`), chosen with `--report`
(`json,junit,html`, `all` by default, or `none`):

- `junit.xml`: one test suite per device and one test case per flow and data row. Failures
  carry the failing step and message. Flaky passes have a `flaky` property and list every
  attempt in `<system-out>`. Screenshots are referenced as `[[ATTACHMENT|path]]`.
- `report.json`: everything, versioned as `"schema": "orbit.report.v1"`.
- `report.html`: one page with no scripts that works offline. Open it from the downloaded
  artifact.

`orbit run --json` also prints live events (JSON lines) on stdout for custom dashboards.

### Saved runs

`--save-log` keeps the whole run as plain files, in a folder of its own under
`<artifacts-dir>/runs/`; the path is printed at the end. The usual reports are still written to
`--artifacts-dir` too. A saved run can be moved, zipped or read by other tools:

| File | What is in it |
| --- | --- |
| `run.json` | title, start (UTC), devices, and for every test its result, times and totals |
| `events.jsonl` | everything that happened, one JSON object a line: `at_ms` from the start of the run, and the `event` |
| `<device>/<job>/steps/` | a picture of the screen and its elements at each step that touches the device |
| `<device>/<job>/` | failure pictures and videos |
| `<device>/<job>/app.log` | the log of the tested app: seconds from the start of the test, level, tag, text (at most 20 MB) |
| `report.json`, `report.html`, `junit.xml` | the reports |

It turns `--perf` on. The numbers are the tested app's own, all its processes together; CPU is a
share of one core, so more than 100 % means more than one core was busy. Pages in a web view are
drawn by another process and are not in them. What could not be measured is `null`, with the reason in `missing`. `events.jsonl`
also has the servers the app was connected to, how it ended (a crash with its reason), and its API
calls [when the app writes them to its log](NETWORK_LINES.md). `app.log` holds whatever the app
prints. Secret values are hidden in all texts; **pictures and videos show what was on the screen**. Orbit deletes
no saved run by itself, so delete old ones on a machine that keeps its files. `--target-fps 60`
counts frames slower than that as slow, instead of slower than the screen can show.

A run that was cut (the machine went down, the process was killed) can be read up to its last
event. If the folder cannot be written, the tests still run and the exit code stays the same.

## Splitting a suite

- `--shard I/N` runs a deterministic share of the flows: every flow lands in exactly one shard.
  Put the index in a CI matrix (see the template).
- Within one machine, flows spread across every connected device; `--parallel N` caps it.
- `--same-test` (or `--replicate`) runs every flow on every device instead (a compatibility matrix).
- `-d "iPhone 18 Pro" -d Pixel_9a --start hidden --stop-after` starts the named devices that are
  off, without a window, and turns them off again, also when a test fails. `--order one-by-one`
  has only one of them on at a time, for a machine with little memory. The same can be written in
  the flow (`run_on`) or in a file for `--devices`, see
  [Flow format](FLOW_FORMAT.md#the-devices-a-test-runs-on).
- `needs: [name]` in a flow means "never at the same time as another flow that needs `name`",
  for shared test accounts and backends.

## Flakiness

- `--retries N` reruns a failed flow on the same device. A later pass is reported **flaky**,
  never plain green, and the exit code stays 0.
- `--retry-other-device` moves a flow that hit a device error to another healthy device.

## GitHub Actions

Copy [`templates/github-actions/orbit.yml`](../templates/github-actions/orbit.yml). It builds
nothing of yours until you fill in the marked lines. It boots an emulator on a Linux runner,
runs two shards, and uploads reports even when tests fail. Orbit's own CI runs the same setup
(`.github/workflows/ci.yml`, job `android`) on `examples/android`.

macOS arm64 runners cannot run Android emulators (no nested virtualization). Use
`ubuntu-latest` for emulators.
