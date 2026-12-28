# Splitting the CLI and core tests across two Macs

Two Macs finished sooner in both trials. They consumed more total worker time.
This experiment applies to the Fleet test suite at `aa8b6763` on 2026-12-28.
The only extra file sent with that revision was the benchmark script.
Fleet 0.24.0 selected idle 10-core Apple M4 workers. All used Rust 1.100.1
except worker D, which used 1.101.0. Two trials with different transfer
times and toolchains do not establish an expected speedup for other runs.

| Trial | One Mac (s) | Two Macs (s) | Elapsed reduction | Worker seconds, one / two |
| --- | ---: | ---: | ---: | ---: |
| 1 | 99.405 | 87.851 | 11.6% | 96 / 139 |
| 2 | 124.383 | 79.481 | 36.1% | 113 / 137 |

Elapsed time starts before the first launch and ends after the last verified pull.
Each job builds, lists and runs the tests twice, first cold and then warm.
The percentages apply to that full sequence, with one sync and one pull per job.
We did not measure end-to-end time for a cold pass alone or for a laptop run.
Worker seconds sum Fleet's reported durations.
The table below gives seconds per job. Each pass shows build, discovery and
test time in that order. Fleet measures selection, sync, submission and pull
separately. These phases can overlap across workers.

| Trial | Worker and group | Select | Sync | Submit | Cold (s) | Warm (s) | Pull |
| --- | --- | ---: | ---: | ---: | --- | --- | ---: |
| 1 | C all | 2.023 | 0.336 | 0.050 | 10.643 / 2.395 / 43.003 | 0.103 / 0.105 / 40.529 | 0.053 |
| 1 | A odd | 2.323 | 0.452 | 0.049 | 10.870 / 2.407 / 23.192 | 0.105 / 0.101 / 23.085 | 0.047 |
| 1 | B even | 3.539 | 3.753 | 0.447 | 10.544 / 2.577 / 33.825 | 0.105 / 0.102 / 31.780 | 0.875 |
| 2 | C odd | 6.441 | 0.642 | 0.210 | 10.429 / 2.407 / 23.297 | 0.105 / 0.101 / 23.219 | 0.051 |
| 2 | D even | 2.449 | 0.303 | 0.045 | 10.504 / 2.382 / 31.393 | 0.102 / 0.100 / 31.940 | 0.050 |
| 2 | B all | 2.472 | 6.232 | 2.510 | 11.242 / 3.334 / 48.697 | 0.093 / 0.102 / 49.371 | 0.047 |

Fleet chose different Macs for the single-worker runs. The two test passes
took 83.532 seconds on C in trial 1 and 98.068 seconds on B in trial 2.
Selection, sync, submission and pull added 2.462 and 11.261 seconds respectively.
The slower baseline in trial 2 contributed to the larger percentage reduction.
These trials cannot separate the effect of splitting the suite from differences
between workers and transfers. A follow-up should use the same two Macs with
matching toolchains, alternate the single worker and swap the groups between Macs.

Each worker ran `cargo test --locked -p fleet-next-rs -p fleet-core --tests`
with `--no-run`, then `-- --list`, then the tests. Cold means an empty
private Cargo target. Warm means repeating those steps immediately in the
same copy. Registry downloads, OS caches and Fleet sync bases were left alone.
The worker disabled the repository's shared build cache with `--no-profile`.

Each group ran 133 tests. The worker sorted unique names with `LC_ALL=C`
and selected alternating names with libtest's `--exact`. Eight names occur
in two binaries. The verifier compared sorted pairs of binary and test name,
preserving every occurrence. All 266 pairs passed exactly once per pass in
both layouts. The SHA-256 of the sorted tab-separated pairs was
`da9c3d9d4cbd61c945453b763d2cdbf7aadb062c250ead86d6143421479b530e`.

## Repeat the experiment

Use the repository root, Bash, jq and Fleet with two free macOS workers.
Run each command in order. The script reserves each worker exclusively
and syncs an isolated copy. Keep the checkout unchanged between runs,
including uncommitted files. Use fresh names for each trial.

```sh
driver=docs/experiments/compare-tests.sh
bash "$driver" all single1
bash "$driver" split pair1
bash "$driver" verify single1 pair1

bash "$driver" split pair2
bash "$driver" all single2
bash "$driver" verify single2 pair2
```

The driver saves job IDs, logs and phase timings under `fleet-out/NAME/`.
The pair's `summary.json` reports both exit codes. Run `verify` to check
the actual test lists and outcomes. Run it within a day for Fleet's timings.

If only the odd group in the first pair failed, run
`bash "$driver" retry pair1 odd`, then `bash "$driver" verify single1 pair1`.
Use `even` for the other group. Retry requires a finished failed job at the
same commit. It keeps earlier attempts and reuses the other group's result.
Fleet selects a worker again on retry. If both groups' latest attempts ran on
the same Mac, the driver marks the comparison invalid in `summary.json`.
Start a new `split` with a fresh name. Exclude all retried runs from timing
comparisons, even when the groups ran on different Macs.
