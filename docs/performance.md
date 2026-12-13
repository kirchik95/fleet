# Fleet · Performance / Производительность

[Protocol and reproduction](agent-protocol.md) · [Протокол и повторение замеров](agent-protocol.ru.md)

## SSH log reads after 0.6.0

[Paired SSH results](benchmarks/ssh-log-tails.json) compare 0.6.0 with the [binary log reply](agent-protocol.md#binary-log-replies-after-060) in the candidate for 0.7.0.
Each arrow goes from 0.6.0 to the candidate. CPU time covers the worker's `fleet-agent stream 1` process across the entire block. Latencies cover individual CLI calls on the Mac. The stream counters include framing and any monitor updates. They exclude SSH transport overhead.

| Worker | Read pattern | Reads per build | Worker CPU, ms | Median, ms | 95th percentile, ms |
| --- | --- | ---: | ---: | ---: | ---: |
| Linux x86-64 | Unchanged | 1,000 | 1,900 → 340 | 13.009 → 11.389 | 17.505 → 15.604 |
| macOS arm64 | Unchanged | 1,000 | 1,180 → 290 | 14.830 → 14.272 | 24.466 → 22.693 |
| Linux x86-64 | Growing | 160 | 240 → 150 | 13.373 → 12.582 | 16.927 → 16.779 |
| macOS arm64 | Growing | 160 | 100 → 50 | 16.240 → 16.119 | 21.702 → 22.208 |
| Linux x86-64 | Last eight lines | 240 | 40 → 50 | 8.296 → 8.461 | 12.370 → 11.794 |
| macOS arm64 | Last eight lines | 240 | 40 → 40 | 11.467 → 11.632 | 17.179 → 17.040 |

The client warmed each connection, alternated which build ran first and checked every reply against the expected bytes. The first block requested the same 1,024 lines (102,200 bytes). The next block appended one line before each pair and requested up to 1,300 lines. The final block requested eight lines from the original file. Each worker used isolated homes. Both mixed-version combinations also passed eight reads per worker. Stopping the test agent restored direct SSH. Restarting it during a job preserved the output and exit code.

For unchanged logs, incoming stream bytes fell about 21.7% on both workers. The Mac's 95th percentile rose by 0.506 ms for growing logs. Very short reads kept the same format and showed no consistent speedup. These are measurements from one run per worker. CPU samples have 10 ms resolution.

Клиент на Mac чередовал порядок запросов к двум сборкам. Он сверял каждый ответ с ожидаемыми байтами.
За 1000 чтений одного журнала процессорное время агента снизилось на 82% в Linux и на 75% в macOS.
Объём входящих данных сократился примерно на 22% на обеих машинах.
При росте журнала агент тратил на 38% меньше процессорного времени в Linux и на 50% меньше в macOS.
Для растущего журнала на Mac 95-й процентиль задержки вырос с 21,702 до 22,208 мс.
Короткие запросы не показали устойчивого ускорения. Результаты относятся к этому набору данных и этим двум машинам.

## SSH log reads and sync after 0.5.0

Клиент на Mac по очереди проверял две версии на одном компьютере с Linux и на одном Mac mini.
Версия `0.5.0` служила базой для каждого сравнения. Рабочие установки не менялись.
Сборка `bfd8def` читает каждый фрагмент журнала один раз. Для больших сообщений она использует LZ4.

The [first comparison](benchmarks/ssh-eaec496.json) used zlib for all eligible responses in `eaec496`.
The client read a 102,200-byte log in 100 pairs per worker.
Median latency rose from 12.262 to 16.305 ms on Linux and from 16.038 to 16.998 ms on macOS.
The [follow-up data](benchmarks/ssh-adaptive.json) compare `0.5.0` with `bfd8def` over SSH. Each arrow starts at the baseline measured in that run.

| Operation | Pairs per worker | Linux x86_64, ms | macOS arm64, ms |
| --- | ---: | ---: | ---: |
| Full log, p50 | 1,000 | 11.966 → 11.930 | 14.028 → 13.397 |
| Full log, p95 | 1,000 | 16.369 → 15.894 | 23.616 → 23.889 |
| Last 8 lines, p50 | 240 | 8.321 → 8.343 | 10.172 → 10.189 |
| Growing log, p50 | 24 | 12.418 → 12.166 | 14.170 → 13.473 |
| Unchanged Git sync, p50 | 10 | 181.197 → 144.053 | 213.412 → 158.425 |
| One file changed, same paths, p50 | 4 | 198.140 → 141.957 | 220.617 → 154.177 |
| Pull and verify a 4 MiB file, p50 | 10 | 160.498 → 154.262 | 161.981 → 164.428 |

Демон получил на 50,5% меньше байтов в серии с полным журналом. Счётчики учитывают заголовки сообщений и фоновые обновления.
Они исключают служебный трафик SSH и передачу файлов через `rsync`.
Время повторной синхронизации сократилось на 20,5% в Linux и на 25,8% в macOS. При неизменном списке файлов Fleet пропускает один вызов SSH.

### Cost and variability

На Linux процесс `fleet-agent stream` затратил 1790 мс процессорного времени на 1000 чтений. В версии `0.5.0` он затратил 1090 мс.
На macOS он израсходовал 1150 мс против 890 мс. Разница за одно чтение составила 0,70 и 0,26 мс соответственно.
В первой сборке с zlib дополнительные затраты достигали 4,50 мс на Linux и 1,60 мс на macOS.
На Mac mini время ответа в 95-м процентиле выросло на 0,273 мс. Короткие запросы к журналу почти не изменились.

The table pools the 300-pair main series and a separate 700-pair repeat for the full log. Percentiles use the nearest rank of all samples.
In the first series, p95 rose from 17.036 to 18.391 ms on Linux and from 33.320 to 38.113 ms on macOS.
In the repeat, p95 fell from 15.926 to 15.299 ms on Linux and from 18.089 to 17.568 ms on macOS.
Network variability limits conclusions about slow responses. Few transfers were timed. The data do not establish a general change in file throughput.

### Test conditions

Each CLI and daemon pair ran in its own directory on the client Mac. An exclusive Fleet job isolated the two agent homes on each worker.
The client selected the remote test home through `fleet exec --stdin`.
Each read had a warm-up. The client alternated the order of the versions in successive pairs.
Elapsed times include CLI startup. CPU counters cover the worker relay and the local daemon separately. They exclude the CLI, SSH, rsync and other processes.
The log contained 1,024 synthetic test lines with a varying case number, digest and duration. The growing-log test appended a line before each pair.
The Git fixture contained 162 files, including a 4 MiB binary. Each pull used a fresh destination and verified SHA-256.

Все ответы совпали с ожидаемыми данными. За время замеров соединения не прерывались.
На каждой платформе старый клиент прочитал журнал у нового агента, а новый клиент — у старого.
В отдельном тесте клиент перешёл на прямое соединение SSH после остановки тестового агента.
После перезапуска агента клиент восстановил общее соединение. Задача завершилась с кодом 0. Журнал и файл результата сохранились.

## Fleet 0.4.0 and 0.5.0

Мы сравнили 0.4.0 и 0.5.0 на одинаковых тестовых задачах. Обе версии использовали включённый мониторинг.
CLI читает задачи, журналы и результаты через открытое соединение. Для запуска по-прежнему нужен отдельный вызов SSH.

We compared release binaries on the same fixtures with monitoring enabled in both versions. All times include CLI startup. `p50` is the median and `p95` the 95th percentile. Lower values mean less time. Arrows show 0.4.0 → 0.5.0.

## macOS arm64 → Linux x86_64 · SSH

Клиент на Mac по очереди запускал обе версии на одной машине Linux. Для каждой команды мы меняли порядок версий в каждой паре. Таблица показывает медиану и 95-й процентиль задержки в миллисекундах за 31 пару. Время включает запуск CLI и вспомогательной команды `fleet exec`.

The macOS controller exercised two isolated worker homes in one reserved Linux job. Both daemons stayed connected. Each SSH invocation ran through the same `fleet exec --stdin` adapter to select the test home. The order alternated within each pair after a warm-up. Session setup cost varies with the network and SSH connection sharing.

| Command | 0.4.0 p50 / p95, ms | 0.5.0 p50 / p95, ms | SSH calls |
| --- | ---: | ---: | ---: |
| `status` | 3.46 / 5.35 | 3.46 / 5.78 | 0 → 0 |
| `jobs` | 550.76 / 652.37 | 10.95 / 21.16 | 31 → 0 |
| `logs` | 474.39 / 524.86 | 8.33 / 13.24 | 31 → 0 |
| `wait` | 490.07 / 585.56 | 8.97 / 16.85 | 31 → 0 |
| `pull` | 478.81 / 655.17 | 8.92 / 12.98 | 31 → 0 |
| `run` | 976.06 / 1161.08 | 594.07 / 683.61 | 62 → 31 |

В парной серии CLI вызвал SSH 31 раз вместо 186. Для `run` медиана снизилась с 976 до 594 мс.
В первой серии из семи последовательных замеров медиана `run` составила 101 мс в версии 0.4.0 и 165 мс в версии 0.5.0.
Время подключения заметно менялось между сериями. Эти цифры относятся к тестовой сети.
Для `pull` тест измерял получение списка файлов без передачи содержимого.

The seven-run pilot used separate sequential batches. Its `run` median increased from 101 to 165 ms. In the 31 alternating pairs it fell from 976 to 594 ms. New SSH invocations were much slower in the paired series. These numbers include the adapter and the test network. They do not predict the duration of a real build or file transfer.

## Local transport / Локальный транспорт

The [Rust benchmark](../crates/cli/examples/agent_bench.rs) ran the real CLI, daemon, relay and worker agent in private homes. Both versions ran on the same host for each OS. One warm-up preceded 35 measurements per command. The transport runs the remote shell locally and counts bytes and invocations. It removes network latency and SSH authentication from this comparison.

Тест передавал команды локально. Он измерял объём данных до шифрования SSH.
В таблицах указано суммарное время процессора для CLI и его дочерних процессов за 35 повторов.
Сюда входят локальная имитация SSH и её дочерние процессы. Фоновые процессы работают отдельно.
Тест явно указывает имя машины. При автоматическом выборе Fleet дополнительно опрашивает машины.

| Command | Workload |
| --- | --- |
| `status` | A recent monitoring snapshot from one worker |
| `jobs` | Three rows from a 12-row history with no active jobs |
| `logs` | Last 20 lines of a 4096-line file |
| `wait` | Result of an already finished job |
| `pull` | Empty artifact manifest. No file transfer. |
| `run` | Foreground `true` with an explicit worker, no profile, sync or Rex |

### Linux x86_64

| Command | 0.4.0 p50 / p95, ms | 0.5.0 p50 / p95, ms | CPU, ms | Bytes | SSH calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| `status` | 4.76 / 5.65 | 7.43 / 7.67 | 156 → 212 | 0 → 0 | 0 → 0 |
| `jobs` | 75.55 / 97.33 | 7.77 / 7.96 | 3083 → 224 | 444073 → 17834 | 35 → 0 |
| `logs` | 19.50 / 19.95 | 6.80 / 7.02 | 647 → 200 | 5635 → 8435 | 35 → 0 |
| `wait` | 41.77 / 49.26 | 6.93 / 7.16 | 1299 → 201 | 124040 → 17028 | 35 → 0 |
| `pull` | 19.50 / 19.96 | 6.99 / 7.26 | 719 → 206 | 64120 → 7980 | 35 → 0 |
| `run` | 154.17 / 221.43 | 137.83 / 248.56 | 3665 → 2432 | 782868 → 194784 | 70 → 35 |
| **Total** | | | 9569 → 3474 | 1420736 → 246061 | 210 → 35 |

### macOS arm64

| Command | 0.4.0 p50 / p95, ms | 0.5.0 p50 / p95, ms | CPU, ms | Bytes | SSH calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| `status` | 4.00 / 4.31 | 3.99 / 4.10 | 111 → 109 | 0 → 0 | 0 → 0 |
| `jobs` | 73.31 / 74.71 | 3.19 / 3.55 | 2462 → 81 | 644204 → 17834 | 35 → 0 |
| `logs` | 9.78 / 9.95 | 3.09 / 3.19 | 254 → 78 | 5635 → 8435 | 35 → 0 |
| `wait` | 16.70 / 17.47 | 3.11 / 3.41 | 425 → 78 | 124040 → 17028 | 35 → 0 |
| `pull` | 10.63 / 11.27 | 3.09 / 3.21 | 275 → 78 | 64120 → 7980 | 35 → 0 |
| `run` | 123.95 / 127.61 | 90.42 / 123.73 | 1751 → 1233 | 777366 → 179539 | 70 → 35 |
| **Total** | | | 5277 → 1657 | 1615365 → 230816 | 210 → 35 |

The benchmark uses `getrusage(RUSAGE_CHILDREN)` to measure CPU time for the CLI and its child processes. With the local transport this includes one-shot shells and their helpers. It excludes long-lived background processes. The payload includes command strings and bytes on stdin, stdout and stderr, including any overlapping monitoring updates. SSH setup, encryption and packet headers are excluded. The SSH column counts new invocations after warm-up. It does not imply a new TCP handshake for every call.

## Memory / Память

| Platform | Daemon, KiB | Worker agent, KiB | SSH relay, KiB | Sum, KiB |
| --- | ---: | ---: | ---: | ---: |
| Linux x86_64 | 7316 → 7136 | 3580 → 3792 | 3540 → 3808 | 14436 → 14736 |
| macOS arm64 | 10160 → 10192 | 2912 → 3008 | 2464 → 3104 | 15536 → 16304 |

Resident set size (RSS) was sampled once per process after the run. The sum can count shared pages more than once. Peak memory and private memory were outside the measurement.

## Limits / Ограничения

На Linux в этом прогоне выросли медиана `status` и задержка `run` на 95-м процентиле.
Для короткого журнала служебные поля и кодирование Base64 увеличили объём данных со 161 до 241 байта за вызов.
Сумма показателей памяти выросла на 300 КиБ в Linux и на 768 КиБ в macOS. Нагрузка и состав процессов влияют на результаты.

A separate run of 100 iterations per command on each OS completed without a stream reconnect. The 0.4.0 CLI with the new agent and the new CLI with the 0.4.0 agent also completed every workload. Both mixed pairs reused monitoring and kept direct SSH for job reads.

[Measured data](benchmarks/0.5.0.json)

## Earlier local zlib experiment

The [development run](benchmarks/stream-compression.json) used the same Linux local transport with monitoring enabled. Each command ran once to warm up and 30 times for measurement. The source still has the 0.5.0 version string. The public 0.5.0 release lacks this compression feature.

The daemon received 77,884 bytes and reported 61,289 bytes saved. Adding the two counters gives 139,173 bytes for the same frames in plain JSON. This is a 44.0% reduction for that incoming stream, including background snapshots and warm-ups. It does not measure TCP traffic, rsync, elapsed build time or net CPU cost. Reproduce with [agent_bench](agent-protocol.md#measure-a-change) and 30 runs. The mix of processes on the worker affects the result.

В [тесте на Linux](benchmarks/stream-compression.json) демон получил 77 884 байта. Те же сообщения без сжатия занимают 139 173 байта.
Экономия составила 44% для входящего потока демона. Тест использовал локальную имитацию SSH и 30 повторов каждой команды.
Замер не учитывает передачу файлов через rsync, сетевые расходы SSH и время сборки проекта.
The tested Rust sources in `eaec496` and `bfd8def` match the release branch at `eab24d8` and `c14200b`, respectively.
