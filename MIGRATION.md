# Переход на Fleet 0.2.0

Команда `fleet` и приложение Fleet Next Live работают на Rust. Оба клиента читают один каталог машин и одну историю задач.
Изменения списка машин из окна видны при следующем запуске CLI.

```text
Терминал / remote-hosts / SwiftBar -> fleet ----------+
                                                      +-> ~/.config/fleet/hosts.json
Fleet Next Live.app ---------------> встроенный fleet +-> ~/.local/state/fleet/client-jobs.jsonl
Fleet Next.app --------------------> симулятор --------> ~/.config/fleet-next/
```

## Перед установкой

1. Сохраните текущие программы, файл `~/.config/fleet/hosts.json` и историю `~/.local/state/fleet/client-jobs.jsonl`.
2. Если вы меняли список машин в окне версии 0.1.0, сравните его с общим каталогом.
3. Перенесите нужные изменения в общий каталог. Затем закройте окно Fleet Next Live сочетанием ⌘Q.

```sh
diff -u ~/.config/fleet/hosts.json ~/.config/fleet-next-live/hosts.json
```

У версии 0.1.0 был отдельный каталог `~/.config/fleet-next-live/`.
Версия 0.2.0 сохраняет старые файлы на диске. Она не объединяет списки автоматически.
Если в старом каталоге есть `state/client-jobs.jsonl`, сохраните из него поля `host` и `job_id` нужных задач.
Клиент найдёт их на машине по этим двум значениям. Смена клиента сохраняет запущенные задачи.

## Как установить

Для сборки нужен стабильный Rust. Для приложения нужна macOS 14 или новее.
Выполните команды в корне проекта.

```sh
./install.sh --skill --app
fleet --version
fleet status --compact --json --no-rex
"$HOME/Applications/Fleet Next Live.app/Contents/MacOS/FleetLive" --check-live
open "$HOME/Applications/Fleet Next Live.app"
```

Проверка `--check-live` требует ответа хотя бы одной машины. Сверьте число доступных машин с ожидаемым.

| Команда | Результат |
| --- | --- |
| `./install.sh` | Собирает Rust CLI. Обновляет ссылки в `~/.local/bin`, доступном `/opt/homebrew/bin` и установленном навыке. |
| `./install.sh --skill --app` | Также устанавливает `remote-hosts` и приложение. Сохраняет местные инструкции и предыдущую версию окна. |
| `./install.sh --update-skill` | Копирует прежний `SKILL.md` в резервный файл и устанавливает версию из проекта. |
| `./install.sh --from-dist --skill --app` | Устанавливает готовую сборку из `dist/compat/`. Проверяет версию, контрольные суммы и подпись приложения. |
| `./Packaging/build-app.sh` | Собирает рабочую версию в `dist/compat/`. Оставляет установленные программы без изменений. |
| `./Packaging/build-app.sh --preview` | Собирает [симулятор](RUST-CLI.md) в `dist/release/`. Параметр `--release` сохраняет старое значение. |

Установщик хранит отдельные версии CLI в `~/.local/share/fleet/releases/`.
При замене приложения он выводит путь к предыдущей версии в `~/.local/share/fleet/rollback/`.
Сборка имеет локальную подпись. Она не проходила нотариальную проверку Apple.

## Настройки и совместимость

- Оба клиента учитывают `FLEET_CONFIG` и `FLEET_STATE_DIR`. Укажите одинаковые пути в окружении обоих процессов.
  Приложение из Finder обычно не получает переменные терминала.
- Навык и SwiftBar используют `fleet`. Команды `fleet-next` и `fleet-next-rs` по умолчанию имитируют запуск.
- Для текущего сеанса CLI учитывает `FLEET_SESSION` и `FLEET_CALLER`. Для продолжения работы из другого сеанса укажите машину и номер задачи.
- Rust сохраняет исключения для `.git`, ключей и файлов окружения даже при `sync --no-default-excludes`.
  Параметр `--include-env` разрешает `.env` и `.env.*`. Проверьте план через `--dry-run` перед передачей файлов.
- Перед `toolchain apply` установите `mise` на рабочей машине. Для передачи файлов нужен rsync.
- На рабочих машинах нужен Python 3 для ограничения времени и проверки файлов. В проекте тесты используют `cli/reference.py` для сравнения версий.

## Как вернуться к прежней версии

1. Закройте приложение. Верните ссылки CLI и навыка на сохранённый исполняемый файл.
2. Откройте прежнее приложение. Проверьте доступность машин через `fleet status --compact --no-rex`.
3. Для продолжения задачи выполните `fleet wait <host> <job_id>`. Получите файлы командой `fleet pull <host> <job_id>`.

Сохраните текущую историю. Копия до перехода не содержит новых задач.
Файл `cli/fleet` в этой версии запускает Rust. Для возврата к Python используйте сохранённую программу.

## Как повторить проверки

```sh
cargo test --locked --release --workspace
./Packaging/build-app.sh
FLEET_TEST_CLI="$PWD/dist/compat/fleet" cargo test --locked --release -p fleet-core --lib cli::contract_tests
python3 -B cli/tests/native_integration.py --compat ./dist/compat/fleet
python3 -B cli/tests/compatibility.py ./dist/compat/fleet
./Packaging/test-install.sh
```

Тесты создают временные каталоги и имитируют SSH. Для проверки остановки нужен доступ к `ps`.
Тесты проверяют команды навыка, формат SwiftBar, обмен задачами между версиями и контрольные суммы файлов.
