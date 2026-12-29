# Developing Fleet

[README](../README.md) · [Repository instructions](../AGENTS.md) · [Monitoring internals](monitoring.md) · [Agent protocol and benchmarks](agent-protocol.md) · [Operator guide](operations.md)

## Choose a profile

| Purpose | macOS binary | Command | Package directory |
| --- | --- | --- | --- |
| Real SSH workers | `FleetLive` | `fleet` | `dist/compat/` |
| Offline demonstration | `FleetNext` | `fleet-next-rs` | `dist/release/` |

The package named `fleet-next-rs` builds both clients and the standalone `fleet-agent` worker binary. The app package defaults to `FleetLive`. Use an explicit binary for the demo. The packaged demo uses a private simulator CLI and its own catalog. See [the simulator guide](../RUST-CLI.md) for standalone CLI overrides.

```text
crates/app  (GPUI views + controller) ----> crates/macos (menu, preferences, alerts)
       |                                           |
       +--------------> crates/core <--------------+
                            ^
                            |
                       crates/cli -----> SSH -----> worker scripts + optional fleet-agent
```

- [Core](../crates/core/src) owns the worker catalog, state models, monitoring and the app's client. [The daemon](../crates/core/src/monitor/daemon.rs) publishes status and events. Keep scheduling and cleanup decisions on direct probes.
- [CLI](../crates/cli/src) owns public command parsing, selection, transfers, job control and worker scripts.
- [Worker agent](../crates/cli/src/bin/fleet-agent) shares one sampler between subscribers. The same binary supervises jobs and hashes outputs in separate processes. See [worker setup](worker-agent.md).
- [App](../crates/app/src) keeps asynchronous work in controllers and renders the current state from views. Update English and Russian strings together.
- [macOS](../crates/macos/src) implements platform integration. Job notifications use UserNotifications in an application bundle. The user must turn them on in Settings. Tests must leave the real permission state alone.

## Build and test

Use stable Rust with edition 2024 support, rustfmt, Clippy, Bash, rsync and Git. The app and full workspace checks need a Mac with Xcode command line tools. The app targets macOS 14 or newer. From the repository root, first check formatting and run the suites that apply to the change.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --release --workspace
```

The [pointer and keyboard tests](../crates/app/src/views/main_window/gestures.rs) drag machines, zoom the map and rename a worker in a window without a display. They need the test support of GPUI:

```sh
cargo test --locked -p fleet-app --features screenshots gestures
```

For the CLI on a Unix worker without the macOS SDK, use `cargo test --locked -p fleet-core -p fleet-next-rs`. The [compatibility suite](../crates/cli/tests/compatibility.rs) uses Cargo's binaries and temporary worker homes. It checks agent lifecycle, job timeouts, recovery, transfers, the simulator and operation without an agent. The [contract suite](../crates/cli/tests/contracts.rs) verifies actual CLI output against the app's data models. These tests need subprocesses, Unix sockets and access to `ps`. They put failing `python` and `python3` stubs on the test path so an accidental runtime dependency fails the suite.

For release-mode CLI checks on Linux or macOS run these commands.

```sh
cargo build --locked --release -p fleet-next-rs --bins
cargo test --locked --release -p fleet-next-rs --test compatibility --test contracts
```

### Shell scripts and continuous integration

The worker scripts in [crates/cli/src/worker](../crates/cli/src/worker) are fragments. Rust fills their placeholders and sends them over SSH. Two checks cover them:

- A [unit test](../crates/cli/src/stage.rs) runs `sh -n` on the scripts that a worker receives, including the runner that travels inside the admission script. It is part of `cargo test`.
- [Packaging/shellcheck.sh](../Packaging/shellcheck.sh) runs [ShellCheck](https://www.shellcheck.net) on every script with the right dialect. Errors fail the check. Pass `warning` to list the warnings too. Some scripts split variables such as `$DCIDS` and `$AGE` into words on purpose, so read a warning before you follow it.

```sh
bash Packaging/shellcheck.sh
```

[GitHub Actions](../.github/workflows/ci.yml) checks formatting, shell scripts and the website on every pull request and on `main`. On Linux it runs Clippy and tests for the CLI and core. The workflow pins the Rust version. Change it together with the Rust version on the workers. The workflow does not build or publish a release.

The `sync-check` job tests the [benchmark scripts](#compare-sync-and-time-to-result) with synthetic data. Run the same tests locally without contacting workers.

```sh
python3 -B -m unittest discover -s docs/experiments/tests
```

GitHub checks macOS only on request, because its Mac runners often have a long queue. Run the macOS checks on your own Mac or on a Mac worker before you merge:

```sh
fleet run --host auto --need macos --sync --isolated --timeout 1200 -- \
  'cargo clippy --locked --workspace --all-targets -- -D warnings &&
   cargo test --locked --workspace &&
   cargo test --locked -p fleet-app --features screenshots gestures'
```

Read a change from another author before you run it on your machine. For a check on a clean Mac, for example before a release, start the workflow by hand. It takes a branch or a tag of this repository:

```sh
gh workflow run ci.yml --ref BRANCH
```

The project profile [.fleet.json](../.fleet.json) turns on `cache`, so isolated copies on a worker [reuse compiled dependencies](operations.md#compiled-cargo-dependencies). Pass `--no-profile` for a build from scratch.

The compatibility suite supplies its own `HOME`, `FLEET_CONFIG`, `FLEET_STATE_DIR` and `FLEET_SSH`. Follow that pattern when adding tests. A temporary state directory alone still permits connections to live workers. Keep the socket path short. A separate `FLEET_SESSION` scopes local job selection.

`fleet version` and `fleet-agent version` report the version, the commit and the platform of the build. The commit comes from the `FLEET_BUILD_COMMIT` variable of the build. Set it for a release build. A worker copy has no Git data, so take the value on the machine with the repository.

```sh
FLEET_BUILD_COMMIT="$(git rev-parse --short=12 HEAD)" cargo build --locked --release -p fleet-next-rs --bins
```

Without the variable the commit is `null` in JSON and `unknown` in text. `--version` prints only `fleet X.Y.Z` or `fleet-agent X.Y.Z`, because the install scripts compare that line.

### Compare sync and time to result

The [benchmark](experiments/compare-sync.py) runs real jobs. Start from the root of a clean Fleet checkout. Substitute two different live CLI binaries for the paths below. Keep the checkout and both binaries unchanged throughout the run. Use a new or empty report directory outside the checkout.

```sh
report_dir="$(mktemp -d)"
python3 -B docs/experiments/compare-sync.py \
  --before /path/to/old/fleet --after /path/to/new/fleet \
  --report-dir "$report_dir" --repeats 4
python3 -B docs/experiments/check-sync.py "$report_dir/report.json"
```

By default the driver selects two Macs and reserves the entire worker for each job. Add `--host NAME` once for a single Mac or twice for two distinct Macs. To measure a single slot, use `--reservation shared` in a separate series with a fresh report directory. Both modes use isolated copies and skip the project profile.

For workers specified with `--host`, the driver records `initial_slots_used` from a direct status check before warmup. This count includes running and starting jobs. Other jobs can start or finish during the series. Automatic selection omits the count, so the checker prints `unknown`.

After warmup, the driver alternates the order of the two clients for each worker and workload. The job labels match within a pair. It verifies the returned commit and compares the downloaded files with local controls for `Cargo.toml` and the Rust sources. If interrupted, use `jobs.jsonl` to check the original worker and job IDs before repeating a series.

Read `summary.by_host_and_workload` in `report.json`. Check the number of complete pairs for each metric. `sync_flags` counts Git base reuse and `submit_modes` counts each client’s submission formats. An `unknown` mode means that the report lacks valid [submission details](commands.md#job-submission-timings). The original measurements appear in `measured_runs`.

| Metric | Measurement |
| --- | --- |
| `sync_ms` | Sync time from the job’s local statistics. |
| `time_to_result_s` | Elapsed time in `run --bg` plus all `wait` calls on the client. |
| `total_with_pull_s` | Time to result plus elapsed time in `pull`. |

The [offline checker](experiments/check-sync.py) calculates paired differences (`after − before`) for each worker, workload and metric. It sets `limit` to the larger of two thresholds. The relative threshold defaults to 15% of the reference median. The absolute threshold defaults to 50 ms for sync and 150 ms for time to result. Override these with `--percent`, `--sync-ms` and `--result-ms`.

The default A/B check requires different CLI digests. For an A/A control run, give `compare-sync.py` the same CLI for `--before` and `--after` and a fresh report directory. Pass `--control` to `check-sync.py` for that report. This mode requires matching CLI digests and checks for noise in either direction.

| Output | A/B | A/A with `--control` |
| --- | --- | --- |
| Reference median | All `before` times in the group | All `before` and `after` times pooled together |
| Result | `REGRESSION` if the median difference exceeds `limit` | `NOISE` if the absolute value of the median difference exceeds `limit` |
| `above` | Pairs whose difference exceeds `limit` | Pairs whose absolute difference exceeds `limit` |
| `max delta` | Largest difference in milliseconds | Difference with the largest absolute value, with its sign preserved |

For example, consider A/A differences of −1000, +1000, −1000 and +1000 ms with a limit of 225 ms. The checker reports `max delta=-1000.000 ms` and `above=4/4`. Each change exceeds the limit by 775 ms in magnitude. The group still passes because the median of the signed differences is zero.

Exit code 0 means no group crossed both limits. Code 1 indicates a regression or excessive noise in a control run. Code 2 means invalid arguments or an unusable report, including missing timings or fewer than `--min-pairs` pairs per group (default 4). A passing result does not establish a general speedup. See the [sync measurements](experiments/sync-results.md) and [launch measurements](experiments/launch-results.md).

### Test the settings workflow

Keep the live catalog and daemon out of tests. The [compatibility suite](../crates/cli/tests/compatibility.rs) uses disposable homes and a fake SSH transport. It covers mixed workers, SSH loss, local statistics, Docker confirmation and the application's update handshake. The [updater](../crates/cli/src/update.rs) tests cover stable release selection, digest changes, target changes, rollback and inactive monitors.

A full upgrade rehearsal needs a disposable home, an older build containing the updater, a test SSH transport and a newer published build. Set `HOME`, `CFFIXED_USER_HOME`, `FLEET_CONFIG`, `FLEET_STATE_DIR` and `FLEET_SSH` to test paths. Set `FLEET_HOMEBREW_BIN` to an empty string. Review the [update plan](fleet-settings.md#cli-updates) and verify that changing a worker invalidates it. After applying the matching plan, check the installed CLI, app signature, daemon and agent versions. Never invoke the system app launcher on a live remote desktop during automated tests.

## Package and verify on macOS

1. Build the two bundles. Each command stages a separate directory, signs the CLI and app locally, checks the profile in a disposable home and writes `SHA256SUMS`.

   ```sh
   ./Packaging/build-app.sh --live
   ./Packaging/build-app.sh --preview
   ```

   To package a matched pair already built for this Mac, pass the paths explicitly.

   ```sh
   FLEET_APP_BINARY="$PWD/target/release/FleetLive" \
   FLEET_NATIVE_BINARY="$PWD/target/release/fleet" \
     ./Packaging/build-app.sh --live
   ```

   On Apple Silicon the source build bundles the native `fleet-agent` next to `FleetLive` if present. For a live package with both offline installers, prepare `macos-arm64/fleet-agent` and `linux-x86_64/fleet-agent` from the same revision in `dist/agents`. Verify their origin and versions on the matching workers first. Supply a trusted `dist/agents/SHA256SUMS` with both relative paths. Export the directory explicitly before packaging and testing. An older archive in `dist/agents` is never selected automatically.

   ```sh
   export FLEET_AGENT_DIR="$PWD/dist/agents"
   ./Packaging/build-app.sh --live
   ```

2. Verify the live package and exercise installation in a temporary home. These commands leave the installed app and CLI alone.

   ```sh
   (cd dist/compat && shasum -a 256 -c SHA256SUMS)
   codesign --verify --deep --strict "dist/compat/Fleet Next Live.app"
   bash Packaging/test-install.sh
   ```

3. For an authorized check against configured workers, run `"dist/compat/Fleet Next Live.app/Contents/MacOS/FleetLive" --check-live`. Compare the number of online workers with the catalog. A single reachable worker is sufficient for a successful exit. Follow the [migration guide](../MIGRATION.md) for installation and rollback.

For a new version, keep the workspace version, `Cargo.lock`, `CFBundleShortVersionString` and `CFBundleVersion` in [Info.plist](../Packaging/Info.plist) in sync. Increment the bundle build number. The signatures are ad hoc. Packaging does not notarize an app or publish a release.

## Refresh the screenshots

The optional `screenshots` feature renders the [app views](../crates/app/src/screenshots.rs) with [public test data](../crates/app/src/screenshots). It is disabled in production builds. Use a graphical macOS session and a copy of the preview bundle so the native notification control has a bundle identity. The export directory must be new.

```sh
./Packaging/build-app.sh --preview
cargo build --locked -p fleet-app --bin FleetNext --features screenshots
tmp="$(mktemp -d)"
cp -R "dist/release/Fleet Next.app" "$tmp/Preview.app"
cp target/debug/FleetNext "$tmp/Preview.app/Contents/MacOS/FleetNext"
codesign --force --sign - "$tmp/Preview.app"
mkdir "$tmp/home"
env -i HOME="$tmp/home" CFFIXED_USER_HOME="$tmp/home" PATH=/usr/bin:/bin LANG=en_US.UTF-8 \
  "$tmp/Preview.app/Contents/MacOS/FleetNext" --screenshots "$tmp/frames"
```

To render only some views, add the beginnings of their file names after the output directory, for example `map menu`.

Review all generated PNG files for both languages, including the [component catalog](design-system.md). Check both appearances of first-run setup, the command palette, parallel tests, task templates, priority selection, the queue, saved drafts, launch errors, the queue on the map, rerun confirmation, the time estimate, the Machines view, filtered list, expanded log, Reserved and Map views, appearance settings, integrations, monitoring panel, collapsed and expanded add-worker forms, agent confirmation, diagnostics, statistics, job analytics, submission details, worker performance, launch delays, worker forecasts, recommendations on the map, forecast results, local and remote comparisons, selection previews, history filters, template editing and updates. Check worker schedules, limits, storage, the icon picker, the rename form, the map with six machines, menu bar, task launch, stop confirmation, cleanup and notifications. Confirm there are no personal paths, real job logs or worker names. After review, copy the images and check the README links.

```sh
cp "$tmp"/frames/en/*.png docs/screenshots/
cp "$tmp"/frames/ru/*.png docs/screenshots/ru/
git diff --check
git status --short
```


## Publish the landing page

The screenshot exporter renders each view at 3× density. It keeps the logical layout at 1160 × 800 points for the main window and 386 × 576 for the menu. Expect 3480 × 2400 pixels and 1158 × 1728 pixels respectively. The exporter renders tiles to avoid scaling the UI to the size of the worker’s display.

Fleet embeds [the shared remote-hosts guide](../skill/SKILL.md) in the Rust CLI. Rebuild the CLI after changing that file. The updater uses the installed client's installer and extracts only the new binaries. The installer asks the new CLI to refresh its guide. Run `bash Packaging/test-skill.sh` against a prebuilt CLI in `dist/compat` to test a clean install, migration, conflicts and an upgrade without a source tree. Use an isolated home for manual tests. Never ship a user's `LOCAL.md` or personal worker inventory.

The compatibility suite executes the single-line `fleet run` preview in the installed guide. Keep that example free of shell quoting so the test can pass arguments directly to the CLI. The test checks individual capability requirements, background execution, worker reservation and directory isolation. For changes to the instructions, also try a fresh agent session with a disposable `LOCAL.md`. Compare the submitted arguments with the dry-run JSON, including the output path and caller.

Keep [CHANGELOG.md](../CHANGELOG.md) and [CHANGELOG.ru.md](../CHANGELOG.ru.md) in sync. Add the newest entry first using a linked version heading, ISO release date, title, bullets and a comparison link. The static page uses matching bullets in both files. Use plain text or inline code in each bullet. The build rejects mismatched dates, versions or bullet counts.

Run `bash landing/build.sh` to build the bilingual site, the changelog and the documentation into `dist/landing`. The home page and the changelog use the WebP screenshots that the documentation build makes. [social.png](../landing/social.png) is the picture of a link preview. After a change of [social.html](../landing/social.html), open it in Chrome at 1200 × 630 and replace the picture with a screenshot. The pages open in English. Add `?lang=ru` to a link to open them in Russian. Preview the output under `/fleet/`, `/fleet/changelog/` and `/fleet/docs/`. Check the version filter after reloading the page. Return to the home page and check both languages, both themes and the zoom dialog. Keep the release number in the download links and asset URLs in sync with GitHub Releases, also in the [quick start](quick-start.md) and in [install.sh](../landing/install.sh), the script behind `curl … | sh`. The [tests of the script](../crates/cli/tests/site_installer.rs) use a local release and a fake system. GitHub Pages serves the root of the separate `gh-pages` branch. Publish the contents of `dist/landing` there and keep `.nojekyll`.

### Two-worker demo

1. In the local preview at `/fleet/?lang=en#demo`, select **2 workers** and click **Run both suites**. Check that the demo shows a worker and a job ID for each suite.
2. Click **Check results**. Verify that `compatibility` passes and `contracts` fails. The next `fleet test` command should contain only `--target contracts`.
3. Click **Retry contracts**. Check that only `contracts` gets a new job ID. Click **Check contracts** and verify that both suites now show a pass.

### App gallery

The [gallery](../landing/gallery.js) runs locally in the browser with sample data. The build reuses the app's machine icons and the documentation's WebP files. If the app layout changes, check the map paths and the positions of the settings buttons against the 1160 × 800 demo window.

1. In Machines, search for `ci@studio`, combine it with Offline, then reset the filters. Check that the selected machine stays open.
2. Drag the log divider and double-click to reset. Try the arrow keys, Home, End and Enter. Enlarge the preview and check that the search and log height survive.
3. In Map, check for a pulse beside each running worker, forge and studio. Pause and resume. With reduced motion enabled, check that the map stays still and the pause button is hidden.
4. Open all seven Settings sections using the sidebar and the section picker. Check both languages and both themes on desktop and mobile.

### Documentation on the website

The build also turns the Markdown files of the repository into the [documentation](https://kirchik95.github.io/fleet/docs/). It needs Node 22.23.4 or later. [Starlight](https://starlight.astro.build) adds the menu, the search and the language switch.

```text
README, docs/, skill/SKILL.md, MIGRATION.md
  -> import.mjs  (links, WebP screenshots)
  -> astro build (pages, search)
  -> check.mjs   (links and anchors)
  -> dist/landing/docs
```

1. Edit the Markdown files in place. Git ignores the generated pages.
2. To add a page, add its files and labels to [pages.mjs](../landing/docs/pages.mjs). A page without a Russian file shows the English text with a notice.
3. Run `npm run dev` in `landing/docs` to preview a change. Run it again after you edit a Markdown file outside that directory.
4. Run `bash landing/build.sh`. It fails on a broken link, a missing screenshot or a missing section.
