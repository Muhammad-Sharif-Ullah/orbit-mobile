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

## Splitting a suite

- `--shard I/N` runs a deterministic share of the flows: every flow lands in exactly one shard.
  Put the index in a CI matrix (see the template).
- Within one machine, flows spread across every connected device; `--parallel N` caps it.
- `--replicate` runs every flow on every device instead (a compatibility matrix).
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
