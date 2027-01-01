# Быстрый старт

[Обзор](../README.ru.md) · [Команды](commands.ru.md) · [Запуск задач](operations.ru.md) · [English](quick-start.md)

Подключите второй компьютер по SSH и запустите на нём первую команду. Команды вы запускаете с Mac на Apple Silicon или с ПК на Linux x86-64. Компьютер, который их выполняет, называется рабочей машиной. На ней может стоять Linux или macOS.

Эти шаги может выполнить ИИ-агент. Скопируйте [готовое задание](https://kirchik95.github.io/fleet/?lang=ru#quick-start) в Claude Code, Codex или другой агент с доступом к терминалу.

## 1. Проверьте SSH

Вместо `linux-box` укажите псевдоним SSH или `user@host` рабочей машины.

```sh
ssh linux-box uname -s
```

При первом подключении SSH покажет ключ рабочей машины и спросит, продолжать ли. Сверьте ключ и ответьте `yes`. Fleet не может ответить за вас. Если рабочая машина — Mac, сначала включите на ней **Системные настройки → Основные → Общий доступ → Удалённый вход**.

Теперь проверьте, что SSH работает без ваших ответов.

```sh
ssh -o BatchMode=yes linux-box uname -s
```

Команда должна вывести `Linux` или `Darwin`. При ошибке найдите сообщение в таблице.

| Сообщение | Что сделать |
| --- | --- |
| `Host key verification failed` | Выполните первую команду и подтвердите ключ. |
| `REMOTE HOST IDENTIFICATION HAS CHANGED` | Ключ машины изменился. Выясните причину, прежде чем подключаться. |
| `Permission denied` | Проверьте имя пользователя. Один раз выполните `ssh-copy-id linux-box`. |
| `Could not resolve hostname` | Проверьте адрес и файл `~/.ssh/config`. |
| `Connection refused`, `Operation timed out` | Проверьте, что машина включена и на ней работает SSH. |

На обоих компьютерах нужен rsync. Рабочей машине также нужны Bash и команда `sha256sum` или `shasum`. В macOS всё это уже есть. На Debian и Ubuntu установите rsync командой `sudo apt install rsync`.

## 2. Установите Fleet

```sh
curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh
```

Скрипт скачает архив для вашей системы, сверит его с `SHA256SUMS` и установит Fleet в домашнюю папку. Пароль не нужен. Если контрольная сумма не совпадёт, установка не начнётся. [Текст скрипта](../landing/install.sh)

- **macOS 14 или новее, Apple Silicon.** Скрипт установит команду `fleet`, приложение Fleet Next Live и [правила для ИИ-агентов](../skill/SKILL.md). Apple приложение не нотариализовала.
- **Linux x86-64 с glibc 2.39 или новее, например Ubuntu 24.04.** Скрипт установит команду `fleet` и правила для ИИ-агентов.

Чтобы установить только команду, отключите остальные части.

```sh
curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh -s -- --no-app --no-skill
```

Проверьте установку командой `fleet --version`. Если оболочка не находит `fleet`, добавьте `~/.local/bin` в `PATH`.

<details>
<summary>Установка вручную</summary>

Скачайте архив, проверьте его и запустите установщик. Параметры `--app` и `--skill` необязательны.

**macOS 14 или новее, Apple Silicon**

```sh
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.36.1/fleet-0.36.1-macos-arm64.zip
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.36.1/SHA256SUMS
shasum -a 256 --ignore-missing -c SHA256SUMS &&
  unzip -q fleet-0.36.1-macos-arm64.zip &&
  cd fleet-0.36.1-macos-arm64 &&
  ./install.sh --from-dist --app --skill
```

**Linux x86-64 с glibc 2.39 или новее, например Ubuntu 24.04**

```sh
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.36.1/fleet-0.36.1-linux-x86_64.tar.gz
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.36.1/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS &&
  tar -xzf fleet-0.36.1-linux-x86_64.tar.gz &&
  cd fleet-0.36.1-linux-x86_64 &&
  ./install.sh --from-dist --skill
```

</details>

<details>
<summary>Сборка из исходного кода</summary>

Установите стабильную версию Rust и выполните команды ниже. Чтобы добавить на macOS приложение и правила для ИИ-агентов, укажите `--app --skill`.

```sh
git clone https://github.com/kirchik95/fleet.git
cd fleet
./install.sh
```

</details>

## 3. Добавьте рабочую машину

Установщик сохраняет существующий список машин. Для первого запуска агент на рабочей машине не нужен.

**С приложением для Mac.** При первой установке с `--app` Fleet предложит добавить машину. Нажмите «Добавить машину». Укажите адрес из шага 1 и нажмите «Проверить SSH». Проверьте данные и сохраните машину. Чтобы добавить другие машины, откройте **Настройки → Машины**.

**Только CLI, версия 0.33.0 или новее.** Укажите адрес из шага 1. Fleet проверит машину по SSH и добавит её в файл `~/.config/fleet/hosts.json`.

```sh
fleet hosts add linux-box --name builder
```

Fleet сам определит систему, процессор, память и Docker. Параметр `--name` задаёт имя машины в командах Fleet. Параметр `--max-jobs` меняет число задач, которые могут выполняться одновременно.

**Вручную.** Файл можно изменить и самостоятельно. Ниже приведён пример для одной машины с Linux. Версия 0.32.0 и более ранние создают файл с двумя машинами для примера. Замените их своими.

```json
[
  {
    "name": "builder",
    "ssh": "linux-box",
    "os": "linux",
    "max_jobs": 2,
    "capabilities": ["linux", "docker"]
  }
]
```

- `name` — имя машины в командах Fleet.
- `ssh` — адрес из шага 1.
- `max_jobs` — сколько задач может выполняться одновременно.
- `capabilities` — метки. Команда `fleet run --need docker` выберет только машину с меткой `docker`.

[Все поля списка машин](../hosts.example.json)

## 4. Запустите команду

```sh
fleet status --direct
fleet run -- uname -sm
```

Первая команда показывает загрузку машины. Вторая запускает на ней задачу, выводит ответ и код завершения.

```text
[fleet] builder 192952-uname--sm-207d6992
Linux x86_64
[fleet] 192952-uname--sm-207d6992 exit=0
```

Здесь `builder` — рабочая машина. После неё указан идентификатор задачи.

## 5. Запустите тесты своего проекта

Перейдите в каталог проекта. Вместо `cargo test` укажите свою команду. На рабочей машине должны быть инструменты проекта, например Cargo или Node.

```sh
fleet run --sync --dry-run -- cargo test
fleet run --sync -- cargo test
```

Первая команда только показывает машину и список файлов. Вторая копирует проект и запускает тесты. Fleet не копирует `.git`, файлы `.env` и закрытые ключи. В проекте Git он также пропускает файлы из `.gitignore`.

Без `--host` Fleet сам выбирает свободную машину из вашего списка. Запущенная задача продолжит работу, даже если ноутбук уснёт.

## Что читать дальше

| Цель | Страница |
| --- | --- |
| Запустить несколько задач сразу или в фоне | [Запуск задач](operations.ru.md) |
| Найти команду или параметр | [Команды](commands.ru.md) |
| Дать ИИ-агентам общие машины | [ИИ-агенты и машины](infrastructure.ru.md) |
| Следить за машинами и журналами в приложении | [Приложение для Mac](fleet-settings.ru.md) |
| Получать показания машин в реальном времени | [Мониторинг](monitoring.ru.md) |
