# Fleet

> Команда `fleet` и приложение Fleet Next Live работают на Rust. Они используют общий каталог машин и историю задач. Перед обновлением прочитайте [инструкцию по переходу](MIGRATION.md). Для [симулятора](RUST-CLI.md) используйте `./Packaging/build-app.sh --preview`.

**Вынос тяжёлых сборок, тестов, бенчмарков и Docker-стеков с ноутбука на удалённые SSH-машины без фоновых демонов.**

[English version (README.md)](README.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/main-light.png">
    <img alt="Fleet Next Live.app — нативный монитор для macOS на GPUI" src="docs/screenshots/main-dark.png" width="100%">
  </picture>
</p>

Репозиторий объединяет три компонента:

1. **`fleet`** — CLI на Rust. Он выбирает свободную машину, копирует код, запускает задачи и проверяет контрольные суммы результатов. Исходный код находится в `crates/cli/`.
2. **`skill/SKILL.md`** объясняет агентам, как запустить задачу командой `fleet run --sync -- <команда>`.
3. **`Fleet Next Live.app`** — нативное macOS-приложение на Rust + [GPUI (`gpui-kit`)](https://crates.io/crates/gpui-kit). Включает виджет в Menu Bar, светлую и тёмную темы, просмотр логов, запуск задач и двухшаговую очистку контейнеров.

## Архитектура

```text
Ноутбук (IDE, git, ИИ-агенты, Fleet Next Live.app)
  │
  ├─ fleet run --sync -- <cmd>            один вызов: выбор ▶ копия ▶ запуск ▶ результат
  │     ├──▶ выбор:  один SSH-опрос на воркер (сокет ControlMaster, ~25–35 мс)
  │     ├──▶ копия:  rsync поверх SSH (без .git и секретов, удаляет стёртые файлы)
  │     └──▶ запуск: задача стартует на воркере отдельно от клиента. Клиент только
  │                  следит за ней и подключается снова, если связь оборвалась
  │
  ├─ fleet run --bg  ▶  fleet wait --last
  │     ├──▶ удалённая сессия Rex `fleet` (живая вкладка, переживает сон)
  │     └──▶ резерв: отдельный фоновый процесс (если Rex не настроен)
  │
  └─ fleet status / jobs / logs / kill / pull / exec / clean / gc / doctor
        └──▶ обычный SSH. Состояние задач хранится на воркере в ~/.local/state/fleet
```

## Возможности

- **Без демонов на воркерах.** Работает поверх обычного `ssh` и POSIX `/bin/sh`, состояние хранится в `~/.local/state/fleet/`.
- **Вынос задачи одним вызовом (`fleet run --sync`).** Команда выбирает воркер, копирует рабочее дерево, запускает задачу внутри копии и возвращает её код выхода. Флаги `--tail N` и `--json` сокращают вывод для агентов. Флаг `--pull` скачивает артефакты.
- **Автовыбор машины (по умолчанию).** Выбирает свободную машину по слотам, CPU, свободной RAM, диску и возможностям (`--need docker`, `--need heavy-ram`, `--fast-single`). Предпочитает воркер, на котором уже есть копия проекта. Если выбранный воркер успели занять, переходит к следующему.
- **Задача переживает клиент.** Задача переднего плана работает на воркере отдельно от клиента. `Ctrl-C` останавливает её. Таймаут инструмента или обрыв связи её не останавливают. Команда `fleet wait --last` снова находит эту задачу.
- **Профиль проекта (`.fleet.json`).** Хранит настройки репозитория: требования к воркеру, переменные окружения, кеш, команду подготовки, таймаут задачи и исключения для копирования.
- **Атомарный контроль слотов.** Воркер проверяет лимит `max_jobs` и блокировку `--exclusive` под коротким `admit.lock`. Флаг `--wait-lock SEC` ждёт освобождения машины без ручных циклов.
- **Чистая остановка (`fleet kill`).** Завершает всю группу процессов задачи, удаляет её Docker-контейнеры с меткой `label=fleet.job=$FLEET_JOB_ID` и снимает блокировки.
- **Синхронизация кода (`fleet run --sync`, `fleet sync`).** По умолчанию копирует отслеживаемые и новые неигнорируемые файлы. Поддерживает `--isolated` (отдельная папка на запуск, после успешной задачи `fleet` её удаляет) и `--ref <sha|branch>` (`git archive`). Исключает секреты (`.env*`, `*.pem`, `*.key`, `*.p12`) и защищает широкие пути от `--delete`.
- **Проверенные артефакты (`$FLEET_OUT` и `fleet pull`).** Каждая задача получает папку `$FLEET_OUT` и атомарный манифест `results/<job_id>.json` с SHA-256. Команда `fleet pull` сверяет хеши, пропускает симлинки и не перезаписывает изменённую локальную копию без `--overwrite`.
- **Результат привязан к коду.** После `--sync` манифест задачи хранит `commit` и `dirty`. При сбое проверьте поле `stage` в ответе JSON. Задача сообщает об ошибке на этапе `run` или `setup`. Fleet указывает этап `validate`, `select`, `sync`, `launch`, `wait` или `pull`.
- **Диагностика (`fleet doctor`) и гигиена (`fleet clean`, `fleet gc`).** Команды `doctor` и `clean` только читают: сверяют версии инструментов, проверяют локальный `rsync` (рабочий тест флагов копирования), находят старые контейнеры (>24 ч), конфликты Mutagen и размер `~/fleet-work`. Команда `fleet gc` удаляет старые логи, результаты, артефакты и разовые рабочие папки. Без `--apply` она только показывает список.
- **Нативный интерфейс для macOS (`Fleet Next Live.app`).** Показывает иконку в Menu Bar со сводкой при наведении (`PC:ok M1:1j M2:ok`), передаёт лог потоком и сообщает о завершении долгой задачи. Замедляет опрос в простое и поддерживает русский и английский языки.

## Быстрый старт

### 1. Установите CLI (и при желании скилл и приложение)

Для сборки нужен стабильный Rust. Выполните команды в корне проекта. На рабочих машинах установите Python 3 и rsync.

```bash
# Только CLI и шаблон ~/.config/fleet/hosts.json
./install.sh

# Для установки навыка и приложения на macOS закройте Fleet Next Live и выполните эту команду
./install.sh --skill --app
```

С флагом `--skill` установщик помещает навык `remote-hosts` в `~/.agents/skills/`. Codex читает его оттуда.
Установщик добавляет ссылки в существующие профили Claude Code, Cursor, Gemini, Grok, Zcode и OMP.
Он сохраняет отдельные версии навыка в папках агентов.

### 2. Настройте список воркеров

Откройте `~/.config/fleet/hosts.json` (шаблон — [hosts.example.json](hosts.example.json)) и укажите алиасы из `~/.ssh/config`:

```json
[
  {
    "name": "linux-box",
    "short_name": "LNX",
    "primary": true,
    "ssh": "linux-box",
    "rex": "",
    "os": "linux",
    "arch": "x86_64",
    "docker": "native",
    "capabilities": ["linux", "x86_64", "docker", "heavy-ram"],
    "protected_containers": ["dev-postgres", "dev-redis"],
    "max_jobs": 4,
    "overflow_priority": 10
  }
]
```

### 3. Включите SSH `ControlMaster` для воркеров (рекомендуется)

Создайте каталог `~/.ssh/cm` (`chmod 700`) и добавьте блок в `~/.ssh/config` только для ваших воркеров (не для `Host *`):

```sshconfig
Host linux-box mac-worker
  ControlMaster auto
  ControlPath ~/.ssh/cm/%C
  ControlPersist 300
  ServerAliveInterval 15
  ServerAliveCountMax 2
```

Это снижает время опроса с ~600 мс до ~30 мс и ускоряет `rsync`.

### 4. Проверьте работу

```bash
fleet status
fleet doctor
fleet clean
```

## Частые команды

<p align="center">
  <img alt="Fleet CLI — статус воркеров, изолированный sync, фоновый запуск и загрузка артефактов с SHA-256" src="docs/screenshots/cli-terminal.png" width="100%">
</p>

```bash
# Выбрать свободный воркер, скопировать рабочее дерево, запустить тесты, показать вывод
fleet run --sync -- cargo test --workspace

# То же, но показать только последние 40 строк и результат (короткий вывод для агентов)
fleet run --sync --tail 40 -- cargo test --workspace

# Чистый снимок коммита в разовой папке
fleet run --sync --ref HEAD -- cargo test --workspace

# Остановить зависшую команду через 15 минут (код выхода 124)
fleet run --sync --timeout 900 -- cargo test --workspace

# Только показать план: выбранный воркер, файлы для копирования, коммит, итоговая команда
fleet run --sync --dry-run -- cargo test --workspace

# Запустить фоновый бенчмарк с эксклюзивной блокировкой и сохранить отчёт
fleet run --sync --need heavy-ram --exclusive --wait-lock 300 --bg --json \
  -- 'pytest --json-report --json-report-file="$FLEET_OUT/report.json"'

# Дождаться последней задачи этой сессии и забрать её проверенные артефакты
fleet wait --last --json
fleet pull --last                      # в ./fleet-out/<host>/<job_id>/

# Посмотреть состояние без занятия слота
fleet status --json --compact          # JSON в одну строку для агентов
fleet exec --host linux-box -- 'df -h ~ | tail -1'
fleet hosts                            # каталог воркеров из hosts.json
fleet gc                               # какие старые данные задач можно удалить (без удаления)
```

### Закреплённые версии инструментов (`fleet toolchain`)

Храните один конфиг [mise](https://mise.jdx.dev) для всех воркеров. Файл лежит в `~/.config/fleet/mise.toml` (или в `$FLEET_TOOLCHAIN`). Пример — [toolchain/mise.toml](toolchain/mise.toml).

```bash
fleet toolchain status           # сверить воркеры с файлом (только чтение)
fleet toolchain apply mac-worker  # установить инструменты через заранее установленный mise
```

Команда `apply` записывает `~/.config/mise/config.toml` на воркере и запускает `mise install` как учтённую задачу. Чужой конфиг mise она не трогает (флаг `--force` заменяет его). Каждая задача получает `~/.local/share/mise/shims` первым в `PATH`, поэтому задачи используют закреплённые версии. Инструменты из системного менеджера пакетов (Docker, PostgreSQL, git) остаются прежними. Их версии показывает `fleet doctor`.

### Профиль проекта (`.fleet.json`)

Храните настройки проекта рядом с кодом. Команда `fleet run` читает файл из корня репозитория. Флаги командной строки имеют приоритет.

```json
{
  "need": ["docker"],
  "cache": true,
  "env": {"RAILS_ENV": "test"},
  "setup": "bundle install --quiet",
  "sync": {"exclude": ["tmp/", "log/"]}
}
```

`fleet run` выполняет команду `setup` перед задачей при каждом запуске с `--sync`. Ключ `"timeout": 900` останавливает задачу через 900 секунд. Ключ `cache` направляет кеши Bundler, npm, Yarn, uv, pip и Cargo в `~/fleet-cache` на воркере.

## Приложение для macOS (`Fleet Next Live.app`)

Требуются macOS 14+ и стабильный Rust.

### Скриншоты

<table>
  <tr>
    <td width="50%" align="center">
      <img alt="Главное окно — тёмная тема" src="docs/screenshots/main-dark.png" width="100%"><br>
      <sub><b>Главное окно (тёмная тема)</b> — метрики воркеров, активная задача, Docker и история</sub>
    </td>
    <td width="50%" align="center">
      <img alt="Главное окно — светлая тема" src="docs/screenshots/main-light.png" width="100%"><br>
      <sub><b>Главное окно (светлая тема)</b> — живые логи и статус эксклюзивной блокировки</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img alt="Окно Run Task" src="docs/screenshots/run-task.png" width="100%"><br>
      <sub><b>Run Task (<code>⌘N</code>)</b> — автовыбор хоста, фоновая вкладка Rex, блокировка и sync</sub>
    </td>
    <td width="50%" align="center">
      <img alt="Окно Clean & Hygiene" src="docs/screenshots/clean-hygiene.png" width="100%"><br>
      <sub><b>Clean &amp; Hygiene (<code>⌘K</code>)</b> — старые контейнеры (&gt;24 ч), конфликты Mutagen и диски</sub>
    </td>
  </tr>
</table>

<p align="center">
  <img alt="Поповер Menu Bar" src="docs/screenshots/menu-bar-popover.png" width="360"><br>
  <sub><b>Поповер Menu Bar</b> — живая сводка (<code>LNX:EXCL M3:ok M1:ok M2:1j</code>), активные задачи и быстрые действия</sub>
</p>

```bash
# Сначала соберите CLI рядом с приложением
cargo build --locked --bin fleet
cargo run -p fleet-app

# Запуск только в Menu Bar (без главного окна)
cargo run -p fleet-app -- --silent

# Соберите и откройте рабочее приложение
./Packaging/build-app.sh
open "dist/compat/Fleet Next Live.app"

# Упаковка бинарного файла, собранного в другом месте (например, на воркере)
FLEET_APP_BINARY=/path/to/FleetLive FLEET_NATIVE_BINARY=/path/to/fleet ./Packaging/build-app.sh
```

### Уведомления

Fleet показывает результат в окне, если задача работала не менее 20 секунд.
По умолчанию системные уведомления выключены.

1. Откройте «Настройки» (`⌘,`) и выберите вкладку «Уведомления».
2. Включите «Показывать уведомления macOS». При первом включении разрешите уведомления в диалоге macOS.
3. Чтобы оставить только сообщения в окне Fleet, выключите этот переключатель.

Если macOS блокирует уведомления, откройте «Системные настройки» → «Уведомления» → Fleet Next Live.
Разрешите уведомления для приложения и проверьте переключатель в Fleet.

### Горячие клавиши

- `⌘R` — обновить статусы, историю и аудит гигиены
- `⌘P` — поставить на паузу или возобновить автообновление
- `⌘N` — открыть окно `Run Task`
- `⌘K` — открыть окно `Clean & Hygiene`
- `⌘,` — открыть настройки машин и уведомлений
- `⌘T` — переключить тему (`Auto` / `Light` / `Dark`)
- `⌘L` — переключить язык (`RU` / `EN`)
- `⌘0` — открыть главное окно
- `Esc` — закрыть открытое модальное окно

## Структура репозитория

```text
.
├── cli/
│   ├── fleet                  # Запуск собранной версии Rust
│   ├── reference.py           # Версия Python для тестов
│   └── tests/test_fleet.py    # Офлайн-тесты: модульные и интеграционные (подставной SSH)
├── skill/
│   └── SKILL.md               # Универсальный скилл для ИИ-агентов
├── crates/
│   ├── cli/                   # Рабочий CLI на Rust и симулятор
│   ├── core/                  # JSON-модели, выбор хоста, асинхронный клиент
│   ├── macos/                 # Menu Bar (NSStatusItem), настройки, запуск терминалов
│   └── app/                   # Интерфейс на GPUI и поповер Menu Bar
├── Packaging/                 # Info.plist, AppIcon.icns, build-app.sh
├── docs/screenshots/          # Скриншоты интерфейса и CLI для README
├── hosts.example.json         # Шаблон конфигурации воркеров
└── install.sh                 # Скрипт локальной установки
```

## Лицензия

[MIT](LICENSE)
