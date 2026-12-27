# Performance

RustChamber publishes a measured performance contract: repeatable harnesses,
committed budgets, and CI gates. Every number is a wall-clock measurement on
the machine that produced it, so read the caveats before comparing hardware.

## Harnesses

| Harness | Command | What it measures |
| --- | --- | --- |
| Headless probe (`crates/rchamber-ui/examples/perf_probe.rs`) | `cargo run --release -p rchamber-ui --example perf_probe -- --json perf-headless.json --budget docs/perf/baseline-linux.json` | Windowless egui layout via `egui::Context::run_ui`, markdown cold/warm, `AppModel::apply` throughput, settings/workspace JSON parsing |
| In-app probe (`crates/rchamber-ui/src/perf.rs`) | `RCHAMBER_PERF_REPORT=perf-app.json RCHAMBER_PERF_SCENARIO=transcript-500 RCHAMBER_PERF_FRAMES=60 cargo run --release -p rchamber` | Real startup checkpoints, first frame, connection settle, per-frame UI callback wall time, RSS |
| App gate (`crates/rchamber-ui/examples/perf_gate.rs`) | `cargo run --release -p rchamber-ui --example perf_gate -- --budget docs/perf/baseline-linux.json --report perf-app.json [--summary summary.md]` | Enforces app memory ceilings and renders the Markdown summary row |

The in-app probe is inert unless `RCHAMBER_PERF_REPORT` points at an output
path: every hook returns after one atomic load and no probe state is created.

Environment variables for the in-app probe:

| Variable | Values | Default |
| --- | --- | --- |
| `RCHAMBER_PERF_REPORT` | JSON report path | unset (probe off) |
| `RCHAMBER_PERF_SCENARIO` | `idle`, `transcript-<n>` (`transcript-500`, `transcript-2000`) | `idle` |
| `RCHAMBER_PERF_FRAMES` | measured frame window, clamped to `1..=3600` | `120` |

## Headless metrics and scenarios

The headless harness needs no window, GPU, or display server and runs on a
plain Linux CI runner. Each metric takes 5 samples and reports
`min`/`median`/`p95`/`max`/`mean`; budget checks use the median.

| Metric | Scenario | How it is measured |
| --- | --- | --- |
| `markdown_64k_cold_ms`, `markdown_64k_warm_ms` | Deterministic 64 KiB markdown corpus (`perf::markdown_corpus`) with `Markdown::show_at` inside a 760 px column and vertical `ScrollArea` | Each sample builds a fresh `egui::Context`, installs fonts, applies the dark palette, and times one `Context::run_ui` frame for cold. Warm times the next frame on the same context and width. |
| `markdown_1m_cold_ms`, `markdown_1m_warm_ms` | Deterministic 1 MiB markdown corpus | Same as above. The corpus mixes headings, paragraphs with inline markup, lists, fenced Rust code, tables and blockquotes. |
| `markdown_file_cold_ms`, `markdown_file_warm_ms` | Optional corpus passed with `--markdown <path>` | Same as above; informational unless budgeted. |
| `model_apply_10k_ms` | 10,000 deterministic synthetic `BackendEvent`s | A pre-built event vector is applied through `AppModel::apply`; events mix `SessionPreview`, `SessionViewed`, `Toast`, `Connection(Ready)` and `Live(TextDelta)`. Allocation of the events and a seeded active chat are outside the timer. |
| `settings_parse_ms` | Synthetic `Settings` JSON | Average of 200 parses (5 batches) of a serialized `Settings` with workspace, endpoint and keybindings set. |
| `workspace_parse_ms` | Synthetic `WorkspaceStore` JSON (64 projects, 8 folders, drafts) | Average of 50 parses (5 batches). |

The report (`rchamber.perf.headless.v1`) records `os`, `arch`, corpus ids with
byte sizes and FNV-1a hashes, every metric sample, budget check results, and
caveat strings.

## In-app scenarios and report fields

The probe injects fixtures in `perf::on_frame` after the first frame has
rendered. The second and third frames are warm-up, then up to `window` frames
are sampled. When the window completes (or a hard cap is reached), the report
is written and the viewport is closed.

| Scenario | Fixture |
| --- | --- |
| `idle` | Nothing injected; normal startup frame loop. |
| `transcript-500` | 500 deterministic messages (`perf::fixture_messages(500)`). |
| `transcript-2000` | 2,000 deterministic messages. |

The transcript fixture mixes user prompts, assistant prose with headings,
lists and blockquotes, fenced Rust code blocks, markdown tables, reasoning
parts, and completed/error tool cards. `transcript-<n>` replaces
`app.model.active` with a synthetic chat containing the fixture so results are
reproducible without an OpenCode server. The transcript renders every turn on
every frame in immediate mode (no virtualization); these scenarios intentionally
expose that re-layout cost rather than a cached steady state.

Report fields (`rchamber.perf.v1`):

| Field | Meaning |
| --- | --- |
| `version`, `os`, `arch`, `scenario` | Report version (`rchamber.perf.v1`), platform, and scenario label. |
| `fixture_hash`, `fixture_messages`, `fixture_bytes` | FNV-1a 64-bit hash (`fnv1a64:...`) of the canonical JSON fixture (empty list for `idle`), message count, and serialized size. |
| `startup.checkpoints[]` | Named marks (`settings_loaded`, `model_ready`, `backend_spawned`) with `at_ms` since process start and `since_startup_ms` since `startup_begin()`. |
| `startup.begin_ms`, `startup.end_ms`, `startup.total_ms` | Wall clock since process start at `startup_begin()`/`startup_end()`, and their difference. |
| `startup.first_frame_ms`, `startup.first_frame_ui_ms` | Wall clock since process start at the first frame callback, and that frame's UI callback time. |
| `startup.connected_ms`, `startup.connection` | First frame where `model.connection` settled to `ready`, `reconnecting` or `failed` (the initial `disconnected` before any backend event is ignored), and the connection state at report time. |
| `frames.window`, `collected`, `total_frames` | Requested sample window, samples collected, and total UI frames seen. |
| `frames.p50_ms`, `p95_ms`, `max_ms`, `min_ms`, `mean_ms`, `samples_ms` | Nearest-rank percentiles and moments of the per-frame UI callback wall time (`Instant::elapsed()` passed to `perf::on_frame`), plus every raw sample. |
| `rss.source`, `after_startup_kb`, `after_first_frame_kb`, `at_end_kb`, `peak_kb` | OS RSS samples in KiB at `startup_end()`, first frame, and report time; `peak_kb` is `VmHWM` and is Linux only. |
| `caveats[]` | Measurement boundary strings repeated in every report. |

Measurement details:

- Process start is captured by `mark_process_start()` as the first statement
  of `main()` in a `OnceLock<Instant>`; it excludes the OS loader and dynamic
  linking.
- `startup_begin()`, checkpoints and `startup_end()` are called from
  `RustChamber::new` around settings load, `AppModel::default()` and backend
  spawn.
- Frame samples are the UI callback wall time of `RustChamber::ui`; they
  exclude tessellation, GPU upload, vsync, and compositor work.
- RSS sampling uses `/proc/self/status` (`VmRSS`/`VmHWM`) on Linux,
  `ps -o rss= -p <pid>` on macOS, and
  `tasklist /FI "PID eq <pid>" /FO CSV /NH` (memory usage column) on Windows.
  No `unsafe` is used.
- Fixtures use a small fixed LCG (no `rand` dependency), so scenario content
  and `fixture_hash` are stable across platforms and runs.

## Budgets

[`docs/perf/baseline-linux.json`](perf/baseline-linux.json) uses schema
`rchamber.perf.budget.v1`.

Headless rules (hard gate in CI job `headless`):

- `baseline_ms` is the committed reference median of 5 samples.
- `limit_ms` is a generous absolute ceiling that catches large regressions
  without failing on CI noise.
- A check fails when the measured median exceeds `limit_ms`, or exceeds
  `baseline_ms * regression_factor` (default `1.3`, i.e. at most 30% slower
  than baseline). Missing metrics fail closed.
- `report_only: true` records the check in the report and summary without
  failing the workflow.

App rules (enforced by `perf_gate` in the CI matrix job `app-probe`):

- `app.rss_limit_kb.<scenario>` holds hard memory ceilings in KiB for
  `after_startup_kb`, `after_first_frame_kb`, `at_end_kb`, and optionally
  `peak_kb`. A missing scenario or missing sample fails closed.
- `app.report_only_ms.<scenario>` holds `startup_total_ms`, `first_frame_ms`,
  `p95_frame_ms` and `max_frame_ms` bounds shown in the summary table. They
  are report-only initially so noisy CI timing never blocks a merge; they
  still make regressions visible in the artifact and table.

CI workflow (`.github/workflows/perf.yml`):

- `headless` runs on `ubuntu-24.04` with a release build and the committed
  budget file; it exits nonzero on any budget breach and uploads
  `perf-headless.json`.
- `app-probe` runs on `ubuntu-24.04` (xvfb plus Mesa software GL/Vulkan via
  `LIBGL_ALWAYS_SOFTWARE=1` and lavapipe), `macos-15-intel` and `windows-2025`. Each job
  runs `idle`, `transcript-500` and `transcript-2000` with
  `RCHAMBER_PERF_FRAMES=60` and `RCHAMBER_THEME=dark`, gates memory ceilings
  through `perf_gate`, appends the Markdown table to
  `$GITHUB_STEP_SUMMARY`, and uploads the JSON reports.

## Caveats

- **Startup starts in `main()`, not the OS loader.** Dynamic linking, runtime
  init, and window/GPU creation before the first eframe callback are excluded
  from `startup.total_ms` (parts fold into `first_frame_ms`).
- **First frame is not connected time.** `first_frame_ms` is a wall-clock mark
  on the first UI frame, not a vsync or GPU present timestamp.
  `connected_ms` is the first frame that observed a settled backend connection
  (`ready`, `reconnecting` or `failed`), not network readiness.
- **CI software GPU is not representative.** Frame timings cover egui CPU work
  (layout and shape generation) inside the UI callback only. Tessellation, GPU
  upload, vsync, compositor, and SwiftShader/lavapipe rasterization are not
  included; CI numbers do not represent GPU frame pacing.
- **Immediate-mode re-layout.** The transcript path lays out every turn each
  frame. Large-transcript frame times intentionally reflect that full cost;
  they are not steady-state cached numbers.
- **Memory is RSS, not private bytes.** RSS includes shared pages, and probes
  run against a clean runner configuration; the app injects synthetic
  transcripts only for `transcript-*` scenarios.
- **Release builds only for budgets.** Local debug builds (`opt-level = 1`
  workspace crates) are much slower and must not be compared with CI budgets.
- **Initial baselines are provisional.** `baseline-linux.json` records the
  reference runner and update date in `notes`; the first Linux CI artifacts
  should be used to confirm or tighten the initial numbers.

## Baseline update procedure

1. Run the harness on the reference runner (or take the latest `perf-headless-linux`
   and `perf-app-*` artifacts from `.github/workflows/perf.yml`).
2. Collect at least three runs and take the median of the per-run medians.
   Do not update a baseline from a debug build or a local laptop without saying so.
3. Update `baseline_ms` in `docs/perf/baseline-linux.json` (round up slightly
   to absorb sampler noise), keep `limit_ms` at roughly 5–10× baseline, and
   refresh `updated`, `platform` and `notes` with runner image and date.
4. Update `app.rss_limit_kb` ceilings only from the observed cross-OS maximum
   with headroom. Keep timing limits under `report_only_ms` until variance
   across runners is understood, then promote individual timing metrics to hard
   gates deliberately.
5. Verify locally before opening a PR:
   `cargo test -p rchamber-ui perf`,
   `cargo run --release -p rchamber-ui --example perf_probe -- --json perf-headless.json --budget docs/perf/baseline-linux.json`,
   and `perf_gate` against a fresh app report.
6. Budget changes are contract changes: include before/after medians and the
   reason in the PR description.

## Local reference run

Measured on 2026-12-26 with release builds on Windows 11 (build 26100),
AMD Ryzen 7 5700 (8 cores / 16 threads), 32 GB RAM, dark theme, with an
existing user config and a local OpenCode server that reached `ready`. These
numbers calibrate the initial provisional budgets only; they are not CI
results.

### Headless (`perf_probe`, release, median of 5)

| Metric | Median | Min | Max |
| --- | ---: | ---: | ---: |
| `markdown_64k_cold_ms` | 54.622 | 51.640 | 67.059 |
| `markdown_64k_warm_ms` | 3.558 | 3.369 | 4.187 |
| `markdown_1m_cold_ms` | 662.861 | 645.435 | 727.825 |
| `markdown_1m_warm_ms` | 61.972 | 59.690 | 73.398 |
| `model_apply_10k_ms` | 0.785 | 0.756 | 1.044 |
| `settings_parse_ms` | 0.002 | 0.002 | 0.002 |
| `workspace_parse_ms` | 0.049 | 0.048 | 0.051 |

A second run while other builds shared the machine measured
`markdown_1m_cold_ms` median 864.513 (max 1550.136) and `markdown_1m_warm_ms`
median 76.498. The committed budget keeps padded baselines and generous caps
for that reason.

### App probe (`rchamber`, release, 60-frame window, dark theme)

| Scenario | Startup ms | First frame ms | Connected ms | Frame p50 ms | Frame p95 ms | Frame max ms | RSS startup MB | RSS first frame MB | RSS end MB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `idle` | 4.0 | 444.6 | 1153.7 | 0.26 | 0.44 | 0.56 | 137.2 | 143.0 | 165.6 |
| `transcript-500` | 3.6 | 423.5 | 1152.5 | 17.4 | 24.1 | 30.1 | 136.9 | 144.4 | 200.6 |
| `transcript-2000` | 3.9 | 403.1 | 1262.1 | 67.6 | 83.0 | 104.0 | 137.0 | 147.1 | 284.6 |

Fixture sizes: `transcript-500` is 500 messages, 320,143 serialized JSON
bytes, hash `fnv1a64:a933f26620d2c6a3`; `transcript-2000` is 2,000 messages,
1,278,074 bytes, hash `fnv1a64:c2718d5cc7921831`; `idle` uses the empty
fixture `fnv1a64:09612b07b5ecb5a5`.

Wall-clock context: the first cold launch measured `begin_ms` 1429.075
(window/GL creation before `RustChamber::new`) and `first_frame_ms` 1648.965;
a warm launch measured `begin_ms` 291.942 and `first_frame_ms` 444.643.
`idle` startup checkpoints were `settings_loaded` 1.046 ms, `model_ready`
2.096 ms and `backend_spawned` 3.785 ms since `startup_begin()`. RSS growth
from the first frame to report time in transcript scenarios comes from the
immediate-mode layout shapes and galleys built for the full transcript.
