# Worker selection experiment / Эксперимент с выбором машины

**Keep the current rules.** The [Rust example](../../crates/core/examples/predict_pick.rs) uses [synthetic data](../../crates/core/examples/predict_pick.json) by default. It writes predictions to standard output. It never connects to workers, opens Fleet's history or changes `fleet run`.

**Сохранить действующие правила.** По умолчанию [пример на Rust](../../crates/core/examples/predict_pick.rs) выводит прогнозы по [учебным данным](../../crates/core/examples/predict_pick.json). Он не подключается к машинам, не открывает историю Fleet и не меняет `fleet run`.

```sh
cargo run --locked -p fleet-core --example predict_pick
cargo test --locked -p fleet-core --example predict_pick
```

```text
                     Requirements::pick  -> current
                    /                              \
JSON -> request                                      + actual -> report
                    \                              /
                     eligible + past     -> shadow
```

## Measured macOS runs / Замеры на macOS

Use `--measured` for the [six pairs on two Macs](paired-pick.md). The replay uses recorded load and end-to-end times. The default example below uses synthetic Docker data.

Параметр `--measured` воспроизводит [шесть пар на двух Mac](paired-pick.md). Пример учитывает измеренную нагрузку и полное время до результата. По умолчанию пример использует учебные данные для Docker.

## Optional paired input / Свои парные замеры

```sh
cargo run --locked -p fleet-core --example predict_pick -- --stdin < pairs.json
```

```json
[
  {
    "request": {"workload": "lib/test", "workers": ["cold", "warm"]},
    "actual": [{"ok": [1, 2, 30]}, {"ok": [1, 1, 11]}]
  }
]
```

Use an anonymized project and task ID for `workload`. Order pairs from oldest to newest. Keep the same two workers in order `[A, B]`. Each `ok` or `failed` entry contains whole seconds for `[wait, sync, run]`. Set the entry to `"no_run"` only for `exclusive` or `offline`. The first pair yields `estimates=[Sparse, Sparse] current=B shadow=B`.

Задайте в `workload` обезличенный код проекта и задачи. Расположите пары от старых к новым. Сохраните порядок двух машин `[A, B]` во всех парах. В `ok` или `failed` укажите время ожидания, передачи файлов и выполнения в целых секундах. Только для `exclusive` и `offline` укажите `"no_run"`. Для первой пары истории нет, поэтому прогноз сохраняет выбор B.

## Interpretation

1. The model assumes two idle Docker workers in one pool, with A as primary. Fleet's `Requirements::pick` selects `current` and checks each worker's eligibility. A worker under an exclusive lock or offline cannot win. `warm` means the required images are present. `cold` means they are missing.
2. The example predicts `shadow` from the last three attempts per workload, worker and cache state. It takes the median of total seconds for waiting, sync and execution. Execution includes setup. A failure in that window, insufficient history, a tie or fewer than two eligible workers preserve the current choice.
3. Only then does the example score both choices against the row's outcomes. It counts failures separately and sums times only where both choices succeed. A row without eligible workers contributes to neither count.

The fixture gives the predictor two faster choices, one slower choice and one additional failure. A slow sync can outweigh faster execution. The extra failure rules out switching even though the sum for successful pairs is smaller.

Real launch history usually records only the selected worker's result. It cannot establish how long the same job would have taken elsewhere. A change would require repeated paired measurements with the same inputs and initial cache conditions. Time to result must fall without increasing failures.

## Как читать результат

1. Модель предполагает две свободные машины с Docker из одной группы. Основная машина — A. `Requirements::pick` выбирает машину `current` и проверяет доступность каждой машины. Fleet исключает отключённые машины и машины с исключительной блокировкой. При `warm` все нужные образы есть на машине. При `cold` их не хватает.
2. Для прогноза `shadow` пример берёт три последние попытки для той же задачи, машины и состояния кеша. Он вычисляет медиану суммы времени ожидания, передачи файлов и выполнения. Время выполнения включает подготовку. Пример сохраняет текущий выбор при сбое среди трёх попыток, нехватке данных, равных оценках или одной доступной машине.
3. Только после прогноза пример сравнивает результаты обеих машин. Он учитывает время, если оба выбора привели к успеху. Сбои он считает отдельно. Если доступных машин нет, пример исключает строку из итогов.

На учебных данных прогноз дважды выбрал более быструю машину и один раз более медленную. Медленная передача файлов может свести на нет выигрыш от быстрого выполнения. Прогноз привёл к одному дополнительному сбою. Поэтому меньшая сумма времени успешных запусков не даёт оснований менять правила.

Обычно история хранит результат только выбранной машины. По нему нельзя узнать время выполнения на другой машине. Для смены правил нужны повторные парные замеры с одинаковыми входными данными и начальным состоянием кеша. Общее время до результата должно сократиться без роста числа сбоев.
