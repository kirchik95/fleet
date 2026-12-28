# Isolated sync with a warm Git base

**Sync was faster in 43 of 64 pairs.** The median paired difference was −19.5 ms. Time to result increased by 17.78 ms across the same pairs. These short tasks give no reason to change how Fleet selects workers. Using past timings to influence selection remains opt-in.

## How to reproduce the comparison

We compared Fleet 0.30.0 with a build containing [#116](https://github.com/kirchik95/fleet/pull/116) and [#117](https://github.com/kirchik95/fleet/pull/117). The candidate used the production code from `431e3bc6` before the version bump. Both clients copied the same clean checkout at `5f42a222` with `--no-profile --sync --isolated`. One workload verified the bytes of `Cargo.toml`. The other verified the list and SHA-256 manifest of 213 Rust files. The repository contained 547 tracked files.

Each series used two Macs. We kept each pair of machines from an earlier run and checked availability before starting. The [published driver](compare-sync.py) selects two available Macs automatically. Run it from a clean Fleet checkout. If using the 0.30.0 checkout, copy the driver from 0.31.0 to a separate directory first.

```sh
python3 /path/to/compare-sync.py --before /path/to/old --after /path/to/new --report-dir /tmp/new-dir --repeats 8
```

The driver alternates client order. Each series excludes four warmup runs. The candidate reported `base_applied_in_prepare=true` in all 64 measured runs. The 0.30.0 client did not report this field.

## Results

A pair consists of two runs on the same worker with the same workload. The paired column shows the median of the individual differences (candidate minus baseline). It can differ from subtracting the two column medians. A negative value favors the candidate. `time_to_result_s` covers launch and wait. `total_with_pull_s` also includes downloading verified outputs.

| Scope | Metric | Pairs | Median Before | Median After | Median Paired Delta | Faster |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| Combined (2 series) | `sync_ms` | 64 | 211 ms | 179.5 ms | -19.5 ms | 43/64 |
| Combined (2 series) | `time_to_result_s` | 64 | 0.62861 s | 0.5904 s | +0.01778 s | 29/64 |
| Combined (2 series) | `total_with_pull_s` | 64 | 0.75696 s | 0.72088 s | +0.01544 s | 31/64 |
| Series 1 (`Mac A`, `Mac B`) | `sync_ms` | 32 | 201 ms | 174.5 ms | -21 ms | 21/32 |
| Series 1 (`Mac A`, `Mac B`) | `time_to_result_s` | 32 | 0.5849 s | 0.58318 s | +0.01101 s | 15/32 |
| Series 1 (`Mac A`, `Mac B`) | `total_with_pull_s` | 32 | 0.68797 s | 0.69269 s | +0.02149 s | 15/32 |
| Series 2 (`Mac C`, `Mac D`) | `sync_ms` | 32 | 224 ms | 197.5 ms | -17 ms | 22/32 |
| Series 2 (`Mac C`, `Mac D`) | `time_to_result_s` | 32 | 1.00967 s | 0.97053 s | +0.02489 s | 14/32 |
| Series 2 (`Mac C`, `Mac D`) | `total_with_pull_s` | 32 | 1.1061 s | 1.08263 s | +0.00029 s | 16/32 |

## Per-Worker `sync_ms` (16 Pairs Each)

| Worker | Series | Pairs | Median Before | Median After | Median Paired Delta | Faster |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `Mac A` | 1 | 16 | 213 ms | 174.5 ms | -35 ms | 12/16 |
| `Mac B` | 1 | 16 | 187 ms | 175.5 ms | -17 ms | 9/16 |
| `Mac C` | 2 | 16 | 214 ms | 254.5 ms | -4.5 ms | 8/16 |
| `Mac D` | 2 | 16 | 230 ms | 185.5 ms | -44 ms | 14/16 |

## Limits

On Mac C only 4 of 16 pairs finished faster with the candidate. The median time to result increased by 1.359 s per pair. The median paired increase for submission alone was 522 ms. In a separate follow-up with identical job labels, sync on Mac C was 10 ms faster per pair. Time to result increased by 1.99 s per pair (16 pairs, median differences). The cause remains unclear. We cannot infer a general speedup for builds or tests from these measurements.

## Краткий итог

Мы сравнили 64 пары запусков на четырёх Mac. В 43 парах Fleet синхронизировал проект быстрее. По всем 64 парам медиана разности времени синхронизации составила −19,5 мс. Время до результата по тем же парам выросло на 17,78 мс. С учётом получения файлов разница составила 15,44 мс.

На Mac C медиана разности времени до результата составила +1,36 с. В отдельной серии с одинаковыми названиями задач она составила +1,99 с. Причину установить не удалось. Мы сохранили правила выбора машин. Учёт времени прошлых запусков можно включить отдельно.
