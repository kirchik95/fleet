# Как установить агент Fleet на рабочую машину

[English](worker-agent.md) · [Мониторинг](monitoring.ru.md) · [Работа с задачами](operations.ru.md)

Fleet может запускать задачи, проверять файлы и опрашивать машину по SSH без агента.
Установите `fleet-agent`, чтобы контролировать задачи на Rust и передавать данные нескольким клиентам.
Мониторинг включается отдельно. Вместо `builder` подставьте имя машины из `fleet hosts`.

Для [сохранения изменений исходников](commands.ru.md#проверка-изменений-исходников) установите `fleet-agent` версии 0.25.0 или новее. Включать мониторинг для этого не нужно.

```text
fleet status / Fleet Next Live / jobs / logs / wait / pull (список файлов)
         |
    fleet daemon --- SSH ---> fleet-agent stream 1 ---> v1.sock ---> fleet-agent serve

fleet run ---------- SSH ---> stage 1 или sh -s ---> runner.sh ---> supervise / artifacts
```

Fleet поддерживает [первую установку из Fleet Next Live](monitoring.ru.md#как-добавить-машину-и-установить-агент).
Команда `fleet agent install` поддерживает два дополнительных параметра.

- Для первой установки укажите точное имя машины и `--if-missing-at SSH_TARGET`. Возьмите адрес из поля `ssh` в ответе `fleet agent status HOST --json`. Если адрес изменился или агент уже установлен, Fleet прервёт установку. Для обновления пропустите этот параметр.
- Для проверки файла перед отправкой укажите `--sha256 DIGEST`. Возьмите контрольную сумму из файла `SHA256SUMS` доверенной сборки.

## Как установить агент

Используйте доверенную сборку той же версии Fleet для системы и процессора рабочей машины.
Например, для Mac с Apple Silicon и Linux на x86-64 нужны разные файлы.
Rust нужен только на машине, где вы собираете агент. Сначала проверьте связь командой `fleet status builder --direct`.

**Установка из архива.** Каждый [архив Fleet 0.36.0](https://github.com/kirchik95/fleet/releases/tag/v0.36.0) содержит агенты для обеих платформ.
Откройте распакованный каталог. Проверьте контрольные суммы перед установкой.
На Linux вместо `shasum -a 256 -c SHA256SUMS` можно выполнить `sha256sum -c SHA256SUMS`.
Если рабочая машина использует процессор Apple Silicon, замените в команде `linux-x86_64` на `macos-arm64`.

```sh
(cd dist/agents && shasum -a 256 -c SHA256SUMS)
fleet agent install builder --binary ./dist/agents/linux-x86_64/fleet-agent
```

Если агент уже работал, после установки выполните `fleet agent restart builder`.

**Сборка на рабочей машине.** На клиенте откройте каталог проекта Fleet. Отправьте задачу на выбранную машину.

```sh
fleet run --host builder --sync --isolated --no-profile --bg --json -- \
  'cargo build --locked --release --bin fleet-agent && cp "${CARGO_TARGET_DIR:-target}/release/fleet-agent" "$FLEET_OUT/"'
```

Вместо `JOB_ID` подставьте номер задачи из ответа. Если `wait` вернёт `status=timeout`, повторите ожидание с тем же номером.
Получите файл только после того, как задача вернёт `status=finished` и `exit_code=0`. Затем установите агент.

```sh
fleet wait builder JOB_ID --timeout 600 --json
fleet pull builder JOB_ID
fleet agent install builder --binary fleet-out/builder/JOB_ID/fleet-agent
```

**Сборка на клиенте.** Если обе машины используют одну платформу, соберите агент на клиенте.

```sh
cargo build --locked --release --bin fleet-agent
fleet agent install builder --binary "${CARGO_TARGET_DIR:-target}/release/fleet-agent"
```

Установщик проверяет контрольную сумму SHA-256, протокол и версию перед заменой `~/.local/share/fleet/agent/fleet-agent`.
Установщик сохраняет посторонний файл с таким же именем и сообщает об ошибке.
После первой установки мониторинг выключен. Для контроля времени, остановки групп процессов и проверки файлов Fleet уже использует Rust.
Если агент отсутствует, Fleet использует Bash и `sha256sum` или `shasum`.

## Как включить и проверить мониторинг

```sh
fleet agent start builder
fleet agent status builder --json
fleet daemon start
fleet daemon status --json
```

В ответе агента проверьте поля `running` и `enabled`. После первого опроса локальный демон заполнит поля `connected` и `agent_version`.
Если агента не было или он был остановлен, повторное подключение может занять до 60 секунд. Проверьте поле `transport` командой `fleet status builder --json`.
Значение `daemon` означает, что клиент получил данные от демона. Если данные устарели, клиент опросит эту машину по SSH.

Начиная с версии 0.5.0 демон и агент согласуют [протокол чтения](agent-protocol.ru.md) при подключении.
Проверьте поле `workers[].rpc` в выводе `fleet daemon status --json`. Для агента до версии 0.5.0 оно имеет значение `false`.

Агент работает от имени пользователя SSH. Он хранит файлы `enabled`, `v1.lock` и сокет `v1.sock` в закрытом каталоге `~/.local/state/fleet/agent/`.
Агент не открывает сетевой порт. Установщик не создаёт системную службу.
После отключения последнего клиента агент прекращает опросы и ждёт подключения. После перезагрузки машины первая подписка запустит включённый агент.

## Как обновить или остановить агент

Перед обновлением [проверьте установленные версии](screenshots/ru/updates.png).
Чтобы обновить установленные агенты сразу, откройте [«Настройки → Обновления»](fleet-settings.ru.md#как-обновить-fleet). Для работы с одной машиной используйте команды из таблицы.

| Цель | Действие |
| --- | --- |
| Обновить запущенный агент | Повторите установку с новой сборкой. Выполните `fleet agent restart builder`. Сравните `version` и `installed_version` в ответе `fleet agent status builder --json`. |
| Отключить локальный демон | Выполните `fleet daemon stop`. Остальные клиенты продолжат получать данные. |
| Отключить мониторинг для всей учётной записи машины | Выполните `fleet agent stop builder`. Команда отключит запуск при подключении. Fleet продолжит использовать установленный файл для задач. |
| Проверить показания напрямую | Выполните `fleet status builder --direct --json`. |

Запущенные задачи продолжат работу после остановки демона или агента.
Сохраните имя машины и номер задачи для `fleet wait` и `fleet pull`.
