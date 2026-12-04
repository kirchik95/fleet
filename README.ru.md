# Fleet

**Вынос тяжёлых сборок, тестов, бенчмарков и Docker-стеков с ноутбука на удалённые SSH-машины без фоновых демонов.**

[English version (README.md)](README.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/main-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/main-light.png">
    <img alt="Fleet.app — нативный монитор для macOS на GPUI" src="docs/screenshots/main-dark.png" width="100%">
  </picture>
</p>

Репозиторий объединяет три компонента:

1. **`cli/fleet`** — однофайловая утилита на Python 3 (только стандартная библиотека). Она проверяет загрузку воркеров, выбирает свободную машину, ставит атомарные блокировки и переносит изолированные снимки кода. Также она скачивает артефакты с проверкой SHA-256 и сверяет версии инструментов.
2. **`skill/SKILL.md`** — универсальный скилл для ИИ-агентов (Claude Code, Codex, Cursor, Antigravity), чтобы агенты сами отправляли тяжёлые команды через `fleet run --host auto`.
3. **`Fleet.app`** — нативное macOS-приложение на Rust + [GPUI (`gpui-kit`)](https://crates.io/crates/gpui-kit). Включает виджет в Menu Bar, светлую и тёмную темы, просмотр логов, запуск задач и двухшаговую очистку контейнеров.

## Архитектура

```text
Ноутбук (IDE, git, ИИ-агенты, Fleet.app)
  │
  ├─ fleet status / pick / wait / logs / kill / clean / doctor
  │     └──▶ SSH (переиспользует сокет ControlMaster, ~25–35 мс)
  │
  ├─ fleet sync (--isolated --git | --ref) и fleet pull ($FLEET_OUT)
  │     └──▶ rsync поверх SSH (без .git и секретов, проверка SHA-256)
  │
  └─ fleet run --bg
        ├──▶ удалённая сессия Rex `fleet` (живая вкладка, переживает сон)
        └──▶ резерв: фоновый SSH `nohup` (если Rex не настроен)
```

## Возможности

- **Без демонов на воркерах.** Работает поверх обычного `ssh` и POSIX `/bin/sh`, состояние хранится в `~/.local/state/fleet/`.
- **Автовыбор машины (`--host auto`).** Выбирает свободную машину по слотам, CPU, свободной RAM, диску и возможностям (`--need docker`, `--need heavy-ram`, `--fast-single`).
- **Атомарный контроль слотов.** Воркер проверяет лимит `max_jobs` и блокировку `--exclusive` под коротким `admit.lock`. Флаг `--wait-lock SEC` ждёт освобождения машины без ручных циклов.
- **Чистая остановка (`fleet kill`).** Завершает всю группу процессов задачи, удаляет её Docker-контейнеры с меткой `label=fleet.job=$FLEET_JOB_ID` и снимает блокировки.
- **Изолированная синхронизация (`fleet sync`).** Поддерживает `--isolated` (отдельная папка на запуск), `--git` (файлы из `git ls-files`), `--ref <sha|branch>` (`git archive`), исключает секреты (`.env*`, `*.pem`, `*.key`, `*.p12`) и защищает широкие пути от `--delete`.
- **Проверенные артефакты (`$FLEET_OUT` и `fleet pull`).** Каждая задача получает папку `$FLEET_OUT` и атомарный манифест `results/<job_id>.json` с SHA-256. Команда `fleet pull` сверяет хеши, пропускает симлинки и не перезаписывает изменённую локальную копию без `--overwrite`.
- **Диагностика (`fleet doctor`) и гигиена (`fleet clean`).** Только чтение: сверяет версии инструментов на машинах, находит старые контейнеры (>24 ч), конфликты Mutagen и размер `~/fleet-work`.
- **Нативный интерфейс для macOS (`Fleet.app`).** Показывает сводку в Menu Bar (`PC:ok M1:1j M2:ok`), фиксирует открытый лог, замедляет опрос в простое и поддерживает русский и английский языки.

## Быстрый старт

### 1. Установите CLI (и при желании скилл и приложение)

```bash
git clone https://github.com/kirchik95/fleet.git
cd fleet

# Только CLI и шаблон ~/.config/fleet/hosts.json
./install.sh

# Или сразу установить скилл и собрать dist/Fleet.app на macOS:
./install.sh --skill --app
```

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
# Компактный JSON в одну строку для ИИ-агентов
fleet status --no-rex --json --compact

# Выбрать машину, перенести изолированный снимок и запустить тесты
HOST="$(fleet pick --json | jq -r .host)"
DIR="$(fleet sync . "$HOST" --isolated --git --json | jq -r .remote)"
fleet run --host "$HOST" --cwd "$DIR" -- cargo test --workspace

# Запустить фоновый бенчмарк с эксклюзивной блокировкой и сохранить отчёт
fleet run --host auto --need heavy-ram --exclusive --wait-lock 300 --bg --json \
  -- 'pytest --json-report --json-report-file="$FLEET_OUT/report.json"'

# Дождаться завершения и забрать артефакты в ./fleet-out/<host>/<job_id>/
fleet wait linux-box <job_id> --json
fleet pull linux-box <job_id>
```

## Приложение для macOS (`Fleet.app`)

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
# Отладочный запуск
cargo run -p fleet-app

# Запуск только в Menu Bar (без главного окна)
cargo run -p fleet-app -- --silent

# Сборка релизного бандла dist/Fleet.app
./Packaging/build-app.sh
open dist/Fleet.app
```

### Горячие клавиши

- `⌘R` — обновить статусы, историю и аудит гигиены
- `⌘P` — поставить на паузу или возобновить автообновление
- `⌘N` — открыть окно `Run Task`
- `⌘K` — открыть окно `Clean & Hygiene`
- `⌘T` — переключить тему (`Auto` / `Light` / `Dark`)
- `⌘L` — переключить язык (`RU` / `EN`)
- `⌘0` — открыть главное окно
- `Esc` — закрыть открытое модальное окно

## Структура репозитория

```text
.
├── cli/
│   ├── fleet                  # Python 3 CLI (без внешних зависимостей)
│   └── tests/test_fleet.py    # Офлайн unit-тесты
├── skill/
│   └── SKILL.md               # Универсальный скилл для ИИ-агентов
├── crates/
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
