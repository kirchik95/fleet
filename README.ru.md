# Fleet

**С ноутбука запустите сборку на ПК с Linux, а тесты — на Mac mini.** Fleet объединяет ваши компьютеры по SSH. Выберите машину сами или поручите выбор Fleet. Пока другие машины выполняют задачи, продолжайте работу на ноутбуке.

[Попробовать демо](https://kirchik95.github.io/fleet/#demo) · [Скачать Fleet 0.15.0](https://github.com/kirchik95/fleet/releases/tag/v0.15.0) · [Быстрый старт](#быстрый-старт) · [Команды](skill/SKILL.md) · [English](README.md)

**Новое в 0.15.0** · [Образы Docker проекта на любой машине](docs/operations.md#project-images) · [История версий](CHANGELOG.ru.md) · [Сравнить версии](https://kirchik95.github.io/fleet/changelog/?lang=ru)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/map-dark.png">
  <img alt="На схеме Fleet две машины выполняют задачи, а Mac mini свободен" src="docs/screenshots/ru/map-light.png" width="100%">
</picture>

В **Fleet 0.15.0** можно переключаться между двумя видами. На вкладке «Схема» видно, какие машины выполняют задачи, а какие свободны. На вкладке «Машины» можно проверить процессы, контейнеры и расход памяти или открыть журнал задачи. При переключении Fleet сохраняет выбор машины. [Выберите иконку](docs/screenshots/ru/icons.png) для каждой машины в разделе **Настройки → Машины**.

В терминале запустите тесты из каталога проекта на Rust. Fleet выберет машину, скопирует проект в отдельный каталог и запустит команду.

```sh
fleet run --host auto --sync --isolated -- cargo test --workspace
```

Команда `fleet`, приложение **Fleet Next Live** для macOS и навык **remote-hosts** используют общий список машин.
[Мониторинг](docs/monitoring.ru.md) · [Настройки](docs/fleet-settings.ru.md) · [Разработка](docs/development.md)

## Быстрый старт

**Скачать Fleet** · [macOS на Apple Silicon · ZIP](https://github.com/kirchik95/fleet/releases/download/v0.15.0/fleet-0.15.0-macos-arm64.zip) · [Linux x86-64 · TAR.GZ](https://github.com/kirchik95/fleet/releases/download/v0.15.0/fleet-0.15.0-linux-x86_64.tar.gz) · [SHA256SUMS](https://github.com/kirchik95/fleet/releases/download/v0.15.0/SHA256SUMS)

Если у вас версия с 0.8.0 по 0.14.0, откройте «Настройки → Обновления». Для перехода с 0.7.0 или более ранней версии используйте архив. [Как обновить Fleet](MIGRATION.md)

1. **Установите Fleet.** Сверьте контрольную сумму архива с `SHA256SUMS`. Распакуйте архив. На macOS закройте Fleet Next Live. В корне распакованного каталога выполните `./install.sh --from-dist --skill`. На macOS добавьте `--app`, чтобы установить Fleet Next Live.

   Приложение работает на macOS 14 и новее. Рабочим машинам нужны SSH без интерактивного входа, оболочка POSIX, Bash и команда `sha256sum` или `shasum`. Для передачи файлов установите rsync на обе машины.

   **Сборка из исходного кода.** Установите стабильную версию Rust. Затем выполните команды ниже.

   ```sh
   git clone https://github.com/kirchik95/fleet.git
   cd fleet
   ./install.sh
   ```

   Чтобы установить приложение и навык на macOS, закройте Fleet Next Live. Затем выполните `./install.sh --app --skill`. Установщик сохраняет ваши настройки и изменения в навыке.

2. **Добавьте машины.** Откройте «Настройки → Машины» или отредактируйте `~/.config/fleet/hosts.json`. В поле `ssh` укажите имя машины из настроек SSH. В поле `max_jobs` задайте число одновременных задач. [Пример списка машин](hosts.example.json)

   ```json
   [
     {
       "name": "builder",
       "ssh": "linux-box",
       "os": "linux",
       "arch": "x86_64",
       "max_jobs": 2,
       "capabilities": ["linux", "docker"],
       "protected_containers": ["dev-postgres"]
     }
   ]
   ```

3. **Проверьте подключение.** Выполните последнюю команду в проекте с тестами на Rust. Проверьте план запуска. Затем повторите команду без `--dry-run`.

   ```sh
   fleet status --direct
   fleet doctor
   fleet run --host auto --sync --isolated --dry-run -- cargo test
   ```

## Параллельные задачи

Для независимых тестов используйте `fleet run --sync --isolated -- cargo test`. Каждая задача получит отдельную копию проекта.
В файле `.fleet.json` можно задать [имена ресурсов для каждой задачи](docs/operations.md#per-job-resource-names) через `"resource_env": ["TEST_DB_NAME", "CACHE_PREFIX"]`.
Сценарий проекта создаёт и удаляет эти ресурсы.
В поле [`images`](docs/operations.md#project-images) можно перечислить образы Docker проекта. Машина сама соберёт образ из копии проекта, если его на ней нет.

Если несколько задач используют одну базу на машине, укажите для каждой задачи одинаковое имя ресурса через `--lock test-db`.
В окне «Новая задача» введите имена ресурсов через запятую. Остальные задачи смогут занять свободные слоты.
[Резервирование ресурсов](docs/operations.md#reserve-resources-on-one-worker) действует на одной машине и только для задач с одинаковым именем ресурса.

Для замеров производительности или работы без других задач зарезервируйте машину через `--exclusive`.
Статус **«Зарезервирована»** означает, что Fleet блокирует другие запуски на машине даже при низкой загрузке процессора.
Наведите указатель на статус, чтобы увидеть задачу и число занятых слотов.

## Навык remote-hosts

Fleet хранит общие инструкции в `~/.agents/skills/remote-hosts/SKILL.md`. В этом же каталоге сохраните свои правила в `LOCAL.md`.
Укажите там предпочтения по машинам и ограничения для проектов. Агент читает этот файл перед выбором машины.
[Управление машинами и меню macOS](docs/infrastructure.ru.md)

При первой установке добавьте `--skill`. Если вы обновили старый клиент через приложение или CLI, один раз проверьте навык.

1. Выполните `fleet skill status --json`. Если команда вернула `current`, навык уже обновлён.
2. При состоянии `outdated` выполните `fleet skill sync`. Если навык отсутствует (`missing`), для его установки используйте `--skill`.
3. При `state=custom` и `local=false` выполните `fleet skill migrate`. Fleet сохранит резервную копию и перенесёт прежний текст в новый `LOCAL.md`. Оставьте там только свои правила.

При `state=custom` и `local=true` Fleet прервёт перенос и сохранит оба файла без изменений. [Как объединить правила](MIGRATION.md#навык-remote-hosts).
При следующих обновлениях Fleet заменит только неизменённый общий файл. Fleet сохранит личные файлы и отдельные навыки других агентов.

## Как запустить задачу в фоне и получить результат

```sh
fleet run --host auto --sync --isolated --bg --json -- \
  'cargo test --workspace > "$FLEET_OUT/tests.log" 2>&1'
```

Сохраните имя машины `host` и идентификатор задачи `job_id` из ответа. Подставьте их значения вместо `HOST` и `JOB_ID` в команды ниже.
Если ноутбук перейдёт в спящий режим, удалённая задача продолжит работу. После восстановления связи проверьте состояние задачи перед повторным запуском.

```sh
fleet wait HOST JOB_ID --timeout 600 --json
fleet pull HOST JOB_ID
```

Fleet сверит контрольные суммы SHA-256 и запишет файлы в `fleet-out/HOST/JOB_ID/`.
В этом примере тесты пишут вывод в файл. Чтобы читать журнал во время работы, уберите перенаправление вывода и выполните `fleet logs HOST JOB_ID -f`.

| Задача | Команда |
| --- | --- |
| Проверить загрузку машин | `fleet status --compact --json` |
| Запустить тесты на последнем коммите | `fleet run --sync --ref HEAD -- cargo test` |
| Выбрать машину с Docker | `fleet run --sync --need docker -- docker compose build` |
| Занять всю машину для замера | `fleet run --sync --exclusive --wait-lock 300 -- cargo bench` |
| Зарезервировать общую базу на машине | `fleet run --sync --isolated --lock test-db --wait-lock 120 -- cargo test` |
| Проверить свободное место без регистрации задачи | `fleet exec --host builder -- df -h` |
| Получить список задач | `fleet jobs --json` |
| Остановить одну задачу и её дочерние процессы | `fleet kill HOST JOB_ID` |
| Проверить старые контейнеры и свободное место | `fleet clean` |
| Посмотреть список старых данных перед удалением | `fleet gc` |

[Профиль проекта и восстановление задач](docs/operations.md) · [Навык для агентов](skill/SKILL.md)

## Агент на Rust

В Fleet Next Live откройте «Настройки → Добавить». Укажите адрес SSH и включите «Настроить агент после добавления».
Нажмите «Проверить SSH». Проверьте параметры машины и нажмите «Добавить и настроить».
В разделе «Мониторинг» сверьте адрес машины перед установкой. Если агент уже установлен, [обновите его из приложения](docs/fleet-settings.ru.md#как-обновить-fleet) или [через CLI](docs/worker-agent.ru.md#как-обновить-или-остановить-агент).

Клиент и рабочие машины могут работать без Python. Для запуска задач достаточно SSH и системных утилит.
Для фонового мониторинга установите `fleet-agent` на рабочую машину. Он собирает данные один раз для всех клиентов.
Когда последний клиент отключается, агент приостанавливает опрос.

Установите [готовый агент](docs/worker-agent.ru.md#как-установить-агент) из архива выпуска или соберите его для системы и процессора рабочей машины.
Вместо `builder` укажите имя машины из `fleet hosts`. [Как собрать для другой платформы](docs/worker-agent.ru.md)

```sh
cargo build --locked --release --bin fleet-agent
fleet agent install builder --binary ./target/release/fleet-agent
fleet agent start builder
fleet agent status builder --json
```

Включите «Настройки → Мониторинг → Фоновый мониторинг» или выполните `fleet daemon start`.
Демон — это локальный фоновый процесс. Для мониторинга каждой машины он поддерживает одно соединение SSH.
Приложение и CLI получают данные от демона. Когда задача меняет состояние, приложение обновляет окно.

Если демон и агент работают на версии 0.5.0 или новее, команды `jobs`, `logs` и `wait` используют открытое соединение SSH.
Команда `pull` получает по нему список файлов и контрольные суммы. Агент читает данные при каждом запросе.
CLI запускает задачу по отдельному соединению. После загрузки файлов CLI проверяет контрольные суммы.
Машины со старым агентом продолжают работать по SSH. [Протокол и замеры](docs/agent-protocol.ru.md)

```text
fleet status / fleet top / Fleet Next Live
                 |
         локальный сокет Unix
                 |
            fleet daemon
             /        \
          SSH          SSH
          /              \
    fleet-agent       fleet-agent
       Linux             macOS
```

```sh
fleet daemon status --json   # Проверьте соединения, число запросов и объём данных
fleet daemon events --json   # Следите за событиями до нажатия Ctrl-C
fleet status --direct        # Запросите свежие данные по SSH
fleet daemon stop            # Остановите мониторинг без остановки задач
```

Если данные устарели, Fleet опросит эту машину напрямую по SSH. Перед запуском задач и очисткой Fleet всегда проверяет машину напрямую.
После перезагрузки своего Mac снова включите локальный демон. После перезагрузки рабочей машины Fleet запустит включённый агент при первой подписке.
Чтобы отключить агент на машине, выполните `fleet agent stop builder`.
[Как работает мониторинг](docs/monitoring.ru.md)

## Fleet Next Live для macOS

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/main-dark.png">
  <img alt="Машины в Fleet, нагрузка на ПК с Linux и журнал интеграционных тестов" src="docs/screenshots/ru/main-light.png" width="100%">
</picture>

На снимках Fleet показывает демонстрационные данные. [Светлая тема](docs/screenshots/ru/main-light.png) · [Тёмная тема](docs/screenshots/ru/main-dark.png)

- **Открыть журнал.** На схеме нажмите «Открыть журнал» в карточке нужной задачи. Чтобы открыть сведения о машине, нажмите на уже выбранную машину.
- **Запустить задачу.** Нажмите `⌘N` или «Настроить запуск» на схеме. Выберите машину или режим «Авто». Введите команду. Если нужен локальный проект, включите «Скопировать проект» и укажите папку на этом Mac. Проверьте команду и нажмите «Запустить».
- **Остановить задачу.** Нажмите «Остановить». В [окне подтверждения](docs/screenshots/ru/stop-confirm.png) сверьте имя машины и идентификатор задачи. Нажмите «Остановить задачу».
- **Удалить старые контейнеры.** Нажмите `⌘K`. Отметьте контейнеры и нажмите «Продолжить». Перед удалением [проверьте имена контейнеров и машин](docs/screenshots/ru/clean-confirm.png).

Сочетание `⌘,` открывает настройки.
Сочетание `⌘P` приостанавливает автообновление окна. Нажмите `⌘R` для обновления данных, `⌘T` для смены темы или `⌘L` для смены языка.

| Запуск задачи | Проверка перед очисткой |
| --- | --- |
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/run-task.png"><img alt="Выбор машины и просмотр команды" src="docs/screenshots/ru/run-task-light.png" width="100%"></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/clean-hygiene-dark.png"><img alt="Старые контейнеры и место на диске" src="docs/screenshots/ru/clean-hygiene.png" width="100%"></picture> |
| **Фоновый мониторинг** | **Системные уведомления** |
| <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/monitoring.png"><img alt="Состояние соединений и возраст данных" src="docs/screenshots/ru/monitoring-light.png" width="100%"></picture> | <picture><source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/notifications-dark.png"><img alt="Настройки уведомлений macOS" src="docs/screenshots/ru/notifications.png" width="100%"></picture> |

**Системные уведомления по умолчанию выключены.** Откройте «Настройки → Уведомления» и включите «Показывать уведомления macOS».
При первом включении разрешите уведомления в диалоге macOS. Fleet сообщает о завершении задач, которые работали не менее 20 секунд.
Сообщения в окне Fleet остаются видны при любом выборе.

<details>
<summary>Меню macOS и управление окном</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/menu-bar-popover.png">
  <img alt="Загрузка трёх машин и две активные задачи в меню macOS" src="docs/screenshots/ru/menu-bar-popover-light.png" width="386">
</picture>

Меню группирует задачи по сессиям ИИ-агентов или по проектам.
Нажмите «Лог», чтобы открыть журнал выбранной задачи. Перед остановкой Fleet запросит подтверждение.

Нажмите `⌘0`, чтобы открыть главное окно. Клавиша `Esc` закрывает диалог.
Параметр `--silent` запускает приложение в строке меню. После закрытия окна приложение продолжает работать.
После выхода из приложения демон и удалённые задачи продолжают работу.

</details>

## Диагностика, обновления и статистика

Откройте «Настройки». В разделе «Машины» можно проверить подключение.
В разделе «Обновления» можно обновить приложение, CLI и агенты. Установка в фоне требует отдельного разрешения.
В разделе «Статистика» можно сравнить нагрузку машин и результаты задач за 24 часа, 7 или 30 дней.

Откройте [«Статистика → Аналитика»](docs/fleet-settings.ru.md#аналитика-задач), чтобы сравнить время этапов и результаты по ИИ-агентам.
Для одной задачи выполните `fleet stats HOST --job JOB_ID --json`.
Команда `fleet stats --days 7 --compare` сравнит ожидание, загрузку CPU и пик параллельных задач за две соседние недели.

[Инструкция и снимки экранов](docs/fleet-settings.ru.md) · [Диагностика](docs/screenshots/ru/diagnostics.png) · [Обновления](docs/screenshots/ru/updates.png) · [Статистика](docs/screenshots/ru/statistics.png)

## Разработка

- [Дизайн-система и каталог компонентов](docs/design-system.md)
- [Сборка, тесты и подготовка снимков](docs/development.md)
- [Инструкции для агентов](AGENTS.md)
- [Симулятор](RUST-CLI.md) использует отдельный каталог. Соберите его командой `./Packaging/build-app.sh --preview`.
- [Обновление и возврат к предыдущей версии](MIGRATION.md)

[Лицензия MIT](LICENSE)
