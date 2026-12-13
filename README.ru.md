# Fleet

**Запустите сборку на другой машине и продолжайте работать на ноутбуке.** Fleet выбирает машину с Linux или macOS, копирует проект по SSH и показывает вывод команды. Если ноутбук перейдёт в спящий режим, задача продолжит работу. По её идентификатору можно открыть журнал и получить результат.

[English](README.md) · [Быстрый старт](#быстрый-старт) · [Мониторинг](docs/monitoring.ru.md) · [Команды](skill/SKILL.md) · [Разработка](docs/development.md)

В [Fleet 0.6.0](https://github.com/kirchik95/fleet/releases/tag/v0.6.0) можно [управлять агентами из окна Fleet](docs/monitoring.ru.md#как-управлять-агентом-из-приложения).
Демон и агент поддерживают [сжатие сообщений](docs/agent-protocol.ru.md#сжатие-сообщений).
При повторной синхронизации общей копии Git клиент пропускает отправку списка для очистки, если пути не изменились.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/ru/main-dark.png">
  <img alt="Fleet показывает ход тестов на Linux и загрузку двух компьютеров Mac" src="docs/screenshots/ru/main-light.png" width="100%">
</picture>

```sh
fleet run --host auto --sync --isolated -- cargo test --workspace
```

Команда `fleet`, приложение **Fleet Next Live** и навык **remote-hosts** используют общий список машин.
Снимки интерфейса показывают демонстрационные данные. [Светлая тема](docs/screenshots/ru/main-light.png) · [Тёмная тема](docs/screenshots/ru/main-dark.png)

## Быстрый старт

1. **Установите Fleet.** Распакуйте [архив выпуска](https://github.com/kirchik95/fleet/releases/tag/v0.6.0). В корне распакованного каталога выполните `./install.sh --from-dist --skill`. На macOS добавьте `--app`, чтобы установить Fleet Next Live.

   Для сборки из исходного кода установите стабильный Rust и выполните команды ниже. Приложение работает на macOS 14 и новее. Рабочим машинам нужны SSH без интерактивного входа, оболочка POSIX, Bash и команда `sha256sum` или `shasum`. Для передачи файлов установите rsync на обе машины.

   ```sh
   git clone https://github.com/kirchik95/fleet.git
   cd fleet
   ./install.sh
   ```

   Чтобы установить приложение и навык на macOS, закройте Fleet Next Live. Затем выполните `./install.sh --app --skill`. Установщик сохраняет ваши настройки и изменения в навыке. [Переход с прежней версии](MIGRATION.md)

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

## Как запустить задачу в фоне и получить результат

```sh
fleet run --host auto --sync --isolated --bg --json -- \
  'cargo test --workspace > "$FLEET_OUT/tests.log" 2>&1'
```

Сохраните поля `host` и `job_id` из ответа. Подставьте их значения вместо `HOST` и `JOB_ID` в команды ниже.
Если связь прервалась, проверьте состояние задачи перед повторным запуском.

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
| Проверить свободное место без регистрации задачи | `fleet exec --host builder -- df -h` |
| Получить список задач | `fleet jobs --json` |
| Остановить одну задачу и её дочерние процессы | `fleet kill HOST JOB_ID` |
| Проверить старые контейнеры и свободное место | `fleet clean` |
| Посмотреть список старых данных перед удалением | `fleet gc` |

[Профиль проекта и восстановление задач](docs/operations.md) · [Навык для агентов](skill/SKILL.md)

## Агент на Rust

В тестовой сборке можно [установить агент из приложения на Mac](docs/monitoring.ru.md#как-добавить-машину-и-установить-агент).
При повторном чтении журнала агент [тратит меньше процессорного времени](docs/performance.md#ssh-log-reads-after-060).
В версии 0.6.0 установите агент через CLI по инструкции ниже.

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

Сочетание `⌘,` открывает настройки. Нажмите `⌘N` для запуска задачи или `⌘K` для проверки контейнеров.
Сочетание `⌘P` приостанавливает автообновление окна. Нажмите `⌘R` для обновления данных, `⌘T` для смены темы или `⌘L` для смены языка.

| Фоновый мониторинг | Системные уведомления |
| --- | --- |
| [![Состояние соединений и возраст данных](docs/screenshots/ru/monitoring.png)](docs/screenshots/ru/monitoring.png) | [![Настройки уведомлений macOS](docs/screenshots/ru/notifications.png)](docs/screenshots/ru/notifications.png) |
| **Запуск задачи** | **Проверка перед очисткой** |
| [![Выбор машины и просмотр команды](docs/screenshots/ru/run-task.png)](docs/screenshots/ru/run-task.png) | [![Старые контейнеры и место на диске](docs/screenshots/ru/clean-hygiene.png)](docs/screenshots/ru/clean-hygiene.png) |

**Системные уведомления по умолчанию выключены.** Откройте «Настройки → Уведомления» и включите «Показывать уведомления macOS».
При первом включении разрешите уведомления в диалоге macOS. Fleet сообщает о завершении задач, которые работали не менее 20 секунд.
Сообщения в окне Fleet остаются видны при любом выборе.

<details>
<summary>Меню macOS и управление окном</summary>

<img src="docs/screenshots/ru/menu-bar-popover.png" alt="Загрузка трёх машин и две активные задачи в меню macOS" width="360">

Нажмите `⌘0`, чтобы открыть главное окно. Клавиша `Esc` закрывает диалог.
Параметр `--silent` запускает приложение в строке меню. После закрытия окна приложение продолжает работать.
После выхода из приложения демон и удалённые задачи продолжают работу.

</details>

## Разработка

- [Сборка, тесты и подготовка снимков](docs/development.md)
- [Инструкции для агентов](AGENTS.md)
- [Симулятор](RUST-CLI.md) использует отдельный каталог. Соберите его командой `./Packaging/build-app.sh --preview`.
- [Обновление и возврат к предыдущей версии](MIGRATION.md)

[Лицензия MIT](LICENSE)
