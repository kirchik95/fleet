# Developing Fleet

[README](../README.md) · [Repository instructions](../AGENTS.md) · [Monitoring internals](monitoring.md) · [Operator guide](operations.md)

## Choose a profile

| Purpose | macOS binary | Command | Package directory |
| --- | --- | --- | --- |
| Real SSH workers | `FleetLive` | `fleet` | `dist/compat/` |
| Offline demonstration | `FleetNext` | `fleet-next-rs` | `dist/release/` |

The package named `fleet-next-rs` builds both command-line binaries. The app package defaults to `FleetLive`. Use an explicit binary for the demo. The packaged demo uses a private simulator CLI and its own catalog. See [the simulator guide](../RUST-CLI.md) for standalone CLI overrides.

```text
crates/app  (GPUI views + controller) ----> crates/macos (menu, preferences, alerts)
       |                                           |
       +--------------> crates/core <--------------+
                            ^
                            |
                       crates/cli -----> worker scripts over SSH
```

- [Core](../crates/core/src) owns the worker catalog, state models, monitoring and the app's client. [The daemon](../crates/core/src/monitor/daemon.rs) publishes status and events. Keep scheduling and cleanup decisions on direct probes.
- [CLI](../crates/cli/src) owns public command parsing, selection, transfers, job control and worker scripts. [The Python reference](../cli/reference.py) supports compatibility tests.
- [App](../crates/app/src) keeps asynchronous work in controllers and renders the current state from views. Update English and Russian strings together.
- [macOS](../crates/macos/src) implements platform integration. Job notifications use UserNotifications in an application bundle. The user must turn them on in Settings. Tests must leave the real permission state alone.

## Build and test

Use stable Rust with edition 2024 support, rustfmt, Clippy, Python 3, rsync and Git. The app and full workspace checks need a Mac with Xcode command line tools. The app targets macOS 14 or newer. From the repository root, first check formatting and run the suites that apply to the change.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo test --locked --release --workspace
```

For the CLI on a Unix worker without the macOS SDK, use `cargo test --locked -p fleet-core -p fleet-next-rs`. The [compatibility harness](../crates/cli/tests/compatibility.rs) locates both Cargo binaries and runs isolated Python checks. These tests need local subprocesses, Unix sockets and access to `ps`. They substitute local SSH workers.

To test the final executables on macOS, build both profiles and run the standalone checks. Adjust `target` if you set `CARGO_TARGET_DIR`.

```sh
cargo build --locked --release -p fleet-app -p fleet-next-rs --bins
python3 -B cli/tests/native_integration.py --compat ./target/release/fleet
python3 -B cli/tests/daemon.py ./target/release/fleet
python3 -B cli/tests/test_next.py
```

The [daemon suite](../cli/tests/daemon.py) supplies its own `HOME`, `FLEET_CONFIG`, `FLEET_STATE_DIR` and `FLEET_SSH`. Follow that pattern when adding tests. A temporary state directory alone still permits connections to live workers. Keep the socket path short. A separate `FLEET_SESSION` scopes local job selection.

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

Review all seven PNG files per language. Check the light and dark dashboards, the menu bar, task launch, cleanup, monitoring and notifications. Confirm there are no personal paths, real job logs or worker names. After review, copy the images and check the README links.

```sh
cp "$tmp"/frames/en/*.png docs/screenshots/
cp "$tmp"/frames/ru/*.png docs/screenshots/ru/
git diff --check
git status --short
```
