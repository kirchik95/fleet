# Two Macs, six pairs / Два Mac, шесть пар

**Keep the default selection rules.** B returned results sooner in all six pairs.
Each preview selected a worker outside the pair.
Without its timing we cannot claim a gain over `--host auto`.

**Сохранить действующие правила выбора по умолчанию.** Машина B вернула результат быстрее во всех шести парах.
При выборе из всего каталога Fleet каждый раз предлагал машину вне пары.
Её время неизвестно. Эти замеры не доказывают выигрыш по сравнению с `--host auto`.

## Measurements / Замеры

Columns A and B show seconds **to result / on worker**. Scores come from
`Requirements::evaluate()` on separate readings of A and B. Lower wins.
The last two columns replay a pool containing only A and B.

В столбцах A и B указаны секунды **до результата / на машине**.
Функция `Requirements::evaluate()` рассчитала оценки по отдельному опросу A и B.
Побеждает меньшая оценка. Последние два столбца показывают выбор только между A и B.

| Pair / Пара | Order / Порядок | A | B | Scores / Оценки A, B | `pick` | `shadow` |
| --- | --- | ---: | ---: | --- | --- | --- |
| Warm-up / Прогрев | AB | 26.534 / 18 | 18.861 / 16 | — | — | — |
| 1 | BA | 26.394 / 16 | 17.228 / 15 | — | — | — |
| 2 | AB | 18.484 / 14 | 17.536 / 14 | — | — | — |
| 3 | BA | 22.151 / 15 | 17.875 / 15 | 0.762, 0.448 | B | — |
| 4 | AB | 18.050 / 15 | 17.631 / 14 | 0.820, 0.524 | B | B |
| 5 | BA | 19.829 / 16 | 17.278 / 14 | 0.622, 0.488 | B | B |
| 6 | AB | 25.222 / 15 | 17.467 / 14 | 0.550, 0.550 | A | B |

## Reproduce / Как повторить

The first two commands replay the [anonymized measurements](../../crates/core/examples/predict_pick/measured.json)
and run the [example's tests](../../crates/core/examples/predict_pick/measured.rs) without contacting workers.
The last command starts **14 real jobs** from the repository root.
It needs Bash, jq, Fleet and two free Macs. Keep the private files under `fleet-out/pick.*/` local.

Первые две команды воспроизводят [обезличенные замеры](../../crates/core/examples/predict_pick/measured.json)
и запускают [тесты примера](../../crates/core/examples/predict_pick/measured.rs) без подключения к машинам.
Последняя команда запускает **14 реальных задач** из корня проекта.
Для неё нужны Bash, jq, Fleet и два свободных Mac.
Храните файлы из `fleet-out/pick.*/` только на своём компьютере.

```sh
cargo run --locked -p fleet-core --example predict_pick -- --measured
cargo test --locked -p fleet-core --example predict_pick
bash docs/experiments/compare-pick.sh
```

```text
preview   |-- time A / время A --|  |-- time B / время B --|  pull A, B
          run A   ->   wait A       run B   ->   wait B
```

## Method and limits

1. On 2026-12-28 Fleet 0.28.0 assigned two free 10-core arm64 Macs to a
   `fleet test --dry-run` plan. We kept both workers fixed. Before each pair
   we recorded a separate `fleet run --host auto --dry-run` with the actual workload.
   The preview chose A for the warm-up and a worker outside the pair for runs 1–6.
2. The [driver](compare-pick.sh) launches one job at a time, alternating the order.
   Each exclusive job syncs an isolated copy of commit `f3307da227b0f808d442cfc95a854f384851c81c`
   and runs `cargo test --locked -p fleet-app --features screenshots gestures`.
   With `--ref`, Fleet 0.28.0 sends an archive. The Git sync base cannot be reused
   (`base_hit` is absent). Each Mac reused its own Cargo dependency cache.
   We did not clear caches or assume the warm-up started cold.
3. Bash times each pinned launch through its own `fleet wait`, including admission,
   file transfer, submission and collecting the result. It excludes the separate
   preview, the other job and `fleet pull`. Worker time is Fleet's whole-second
   `duration_s`, including preparation. All 14 exits were zero. Verified logs
   showed the same 39 passing tests and Rust and Cargo 1.100.1 in every job.

We took separate `fleet status --direct` readings for pairs 3–6 during the previews.
The published driver collects a reading before every preview.
The snapshots showed both workers idle with no active or starting jobs.
They do not reconstruct the full catalog at the instant of selection.

The replay leaves out the warm-up. For pairs 4–6, `shadow` chooses the lower
median time to result over the **previous three pairs**.
A tie or any failure in that window preserves the two-worker `Requirements::pick()` choice.
We count failures separately and compare times only when both choices succeeded.
The two-worker totals were **60.131 s for `pick` and 52.376 s for `shadow`**, with zero failures each.

The entire difference came from pair 6. The scores tied, so catalog order favored A.
Fleet reported `sync_ms` of 8203 on A and 2916 on B.

The previous three jobs gave worker medians of 15/15, 15/14 and 15/14 seconds for A/B.
None reached a five-second advantage. Worker history alone misses transfer time.
Three overlapping windows on a single workload cannot establish a general speedup or failure rate.

## Методика и ограничения

1. 28 декабря 2026 года Fleet 0.28.0 выбрал два свободных Mac с десятью ядрами и архитектурой arm64.
   Команда `fleet test --dry-run` назначила машины A и B. Состав пары не менялся.
   Перед каждой парой мы запускали `fleet run --host auto --dry-run` с той же нагрузкой.
   Для прогрева Fleet выбрал A. Для пар 1–6 Fleet выбирал машины вне пары.
2. [Сценарий](compare-pick.sh) запускает задачи по одной и чередует порядок машин.
   Задача занимает всю машину. Fleet передаёт отдельную копию коммита `f3307da227b0f808d442cfc95a854f384851c81c`.
   Машина выполняет `cargo test --locked -p fleet-app --features screenshots gestures`.

   С параметром `--ref` Fleet 0.28.0 передаёт архив без базовой копии Git. Поле `base_hit` отсутствует.
   Каждый Mac повторно использовал свой кеш зависимостей Cargo. Мы не очищали кеши перед прогревом.
3. Bash измеряет время от запуска `fleet run` на заданной машине до ответа `fleet wait`.
   В замер входят проверка доступности, передача файлов, отправка команды и получение результата.
   Отдельный предварительный выбор, время другой задачи и `fleet pull` в замер не входят.
   В поле `duration_s` Fleet сообщает время на машине с учётом подготовки в целых секундах.
   Все 14 задач вернули код 0.

Мы сверили журналы всех запусков. В каждом прошли одни и те же 39 тестов. Обе машины использовали Rust и Cargo 1.100.1.

Во время предварительного выбора для пар 3–6 мы отдельно опросили обе машины через `fleet status --direct`.
Опубликованный сценарий опрашивает машины перед каждым предварительным выбором.
Обе машины имели состояние `idle`. На них не было активных или запускаемых задач.
По этим снимкам нельзя восстановить состояние всего каталога в момент выбора.

Пример исключает прогрев. Для пар 4–6 прогноз `shadow` выбирает меньшую медиану времени до результата за **три предыдущие пары**.
При равенстве медиан или сбое за эти три пары прогноз сохраняет выбор `Requirements::pick()` между A и B.
Пример считает сбои отдельно. Он сравнивает время только при успехе обоих вариантов.
Суммарное время составило **60,131 с для `pick` и 52,376 с для `shadow`**. В обоих случаях сбоев не было.

Вся разница пришлась на шестую пару. Оценки совпали.
В этом случае пример выбирает первую из двух машин в каталоге. В замерах это A.
По данным `sync_ms`, передача файлов заняла 8203 мс на A и 2916 мс на B.

Перед каждой проверкой мы брали медианы времени на A и B за три предыдущие пары.
Они составили 15/15, 15/14 и 15/14 секунд.
Преимущество ни разу не достигло пяти секунд.
История на машине не учитывает передачу файлов.
Три проверки с общей историей на одной задаче не позволяют оценить выигрыш и частоту сбоев для других задач.
