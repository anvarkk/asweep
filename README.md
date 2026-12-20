# asweep (agentsweep)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)
[![Release](https://img.shields.io/github/v/release/anvarkk/asweep)](https://github.com/anvarkk/asweep/releases/latest)
[![CI](https://github.com/anvarkk/asweep/actions/workflows/ci.yml/badge.svg)](https://github.com/anvarkk/asweep/actions/workflows/ci.yml)
[![Stars](https://img.shields.io/github/stars/anvarkk/asweep)](https://github.com/anvarkk/asweep/stargazers)

**English** · [README.en.md](README.en.md)

asweep наводит порядок после AI-агентов в коде. Он смотрит, что происходило в сессиях
OpenCode, Claude Code, Codex, DeepSeek Harness, Kimi, Antigravity и LM Studio Bionic,
находит оставленный ими мусор и аккуратно убирает его:

- временные файлы и папки в проекте и системном `temp`;
- лишние файлы в домашней папке, если они явно упоминаются в истории сессии
  (по умолчанию эта категория выключена);
- зависшие фоновые процессы (dev-серверы, watcher'ы), которые остались после агента.

Ничего не удаляется сразу. Подтверждённые файлы **перемещаются в «корзину asweep»**
(quarantine) — оттуда их можно вернуть командой `asweep restore`. Безвозвратное удаление
корзины — отдельная команда `asweep purge`, и она тоже сначала показывает, что удалит.

> asweep действительно перемещает и (по отдельной команде) удаляет файлы. Поэтому он всегда
> сначала показывает предпросмотр, а кандидаты «на усмотрение» не отмечает без вас.

> Картинка: [assets/icon.svg](assets/icon.svg) — три горизонтальных штриха фирменной
> «метлы» (верхний и нижний серые, средний янтарный) на графитовой плитке.

## Как установить и запустить

Быстрее всего — установщиком одной строкой: он скачивает архив из
[GitHub Releases](https://github.com/anvarkk/asweep/releases), сверяет SHA-256 с
`SHA256SUMS.txt` и кладёт `asweep`, `agentsweep` и `asweep-desktop` в
`%LOCALAPPDATA%\asweep\bin` (Windows) или `~/.local/bin` (Linux/macOS), добавляя папку в `PATH`.
Права администратора не нужны, хранилища агентов установщик не трогает.

**Windows (PowerShell):**

```powershell
irm https://github.com/anvarkk/asweep/releases/latest/download/install.ps1 -OutFile install.ps1
notepad install.ps1        # необязательно: посмотреть, что запускаете
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

**Linux / macOS:**

```sh
curl -fsSL https://github.com/anvarkk/asweep/releases/latest/download/install.sh -o install.sh
less install.sh            # необязательно: посмотреть, что запускаете
bash install.sh
```

Переменные установщика: `ASWEEP_VERSION` (например, `0.3.0`, по умолчанию последний релиз),
`ASWEEP_INSTALL_DIR` (куда ставить). У `install.ps1` есть флаг `-NoPath` — не трогать `PATH`.

Если скрипты не нужны, архивы можно скачать и распаковать вручную (ниже).

Сначала — графическое окно (оно понятнее для большинства), ниже — TUI для терминала.
Для обеих версий нужен только готовый архив из
[GitHub Releases](https://github.com/anvarkk/asweep/releases): Rust и Node не нужны.

### 1. Графическое окно `asweep-desktop`

| Платформа | Файл |
|---|---|
| Windows x64 | `asweep-<версия>-x86_64-pc-windows-msvc.zip` |
| Linux x64 | `asweep-<версия>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon | `asweep-<версия>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `asweep-<версия>-x86_64-apple-darwin.tar.gz` |

**Windows:** распакуйте архив и дважды кликните по `asweep-desktop.exe` — откроется окно
asweep (без чёрного консольного окна). Ярлык на рабочем столе можно сделать вручную:
правый клик по `asweep-desktop.exe` → «Создать ярлык»; иконка уже встроена в файл.

**Linux / macOS:**

```sh
tar -xzf asweep-<версия>-<платформа>.tar.gz    # или распакуйте zip
chmod +x asweep agentsweep asweep-desktop
./asweep-desktop
```

Как пользоваться окном — в разделе
[«Как пользоваться графическим окном»](#как-пользоваться-графическим-окном).

### 2. TUI и CLI

В тех же архивах лежат `asweep.exe` и `agentsweep.exe` (то же самое, второе имя).

**Windows:** дважды кликните по `asweep.exe` — откроется интерактивный экран в терминале.
Из PowerShell: `.\asweep.exe`.

**Linux / macOS:** `./asweep` (после `chmod +x asweep agentsweep asweep-desktop`).

Перед первым запуском полезно выполнить `asweep doctor` — он покажет, какие хранилища
агентов найдены и всё ли в порядке.

Как пользоваться TUI — в разделе [«Как пользоваться: пошагово (TUI)»](#как-пользоваться-пошагово-tui).

Проверить скачанный архив (необязательно) можно по `SHA256SUMS.txt` из релиза:

```sh
sha256sum -c SHA256SUMS.txt                # Linux
shasum -a 256 -c SHA256SUMS.txt            # macOS
```

```powershell
Get-FileHash .\asweep-*.zip -Algorithm SHA256   # Windows PowerShell — сверить с SHA256SUMS.txt
```

В архиве, кроме бинарников, лежат `README.md`, `README.en.md`, `LICENSE`, `CHANGELOG.md`,
иконки `assets/icon.svg`, `assets/icon.png`, а также `scripts/install.ps1`, `scripts/install.sh`
и каталог `skills/` (скилл для агентов, см. «Плагин для агентов»).

### 3. Только из исходников (если нет готового архива)

Нужен Rust ≥ 1.85 ([rustup.rs](https://rustup.rs)):

```sh
git clone https://github.com/anvarkk/asweep.git && cd asweep
cargo build --release --features desktop --bin asweep-desktop
./target/release/asweep-desktop          # Windows: .\target\release\asweep-desktop.exe
```

На Windows для сборки рекомендуется toolchain MSVC (`stable-x86_64-pc-windows-msvc`); на
Linux нужен `libgtk-3-dev` (см. «Сборка из исходников»).

## Плагин для агентов (Claude Code, Codex, OpenCode)

В репозитории лежит готовый набор-плагин: инструкция для агента
[`skills/asweep/SKILL.md`](skills/asweep/SKILL.md) со справочниками
`references/commands.md` и `references/safety.md` и манифесты для маркетплейсов агентов
(`.claude-plugin/`, `.codex-plugin/`, `.agents/plugins/`). Скилл учит агента правильному
порядку: сначала read-only `asweep scan --json`, затем объяснить `obvious`/`review`, и только
после явного подтверждения — `--yes`; `purge` и `--include-review` агент без вас не запускает;
после применения сообщает `txnId` и команду `asweep restore`.

**Claude Code** (из сессии Claude Code):

```text
/plugin marketplace add anvarkk/asweep
/plugin install asweep@anvarkk-asweep
```

**Codex** (экспериментальный маркетплейс плагинов):

```text
codex plugin marketplace add anvarkk/asweep
```

**OpenCode / Cursor / другие агенты:** скопируйте `skills/asweep` в каталог скиллов агента
(например, `~/.config/opencode/skills/asweep` или `.opencode/skills/asweep` в проекте).

Проверка манифестов и скиллов (нужен только Python 3, стандартная библиотека):

```sh
python scripts/validate_plugins.py
```

Сам `asweep` при этом всё равно должен быть установлен (раздел выше): плагин — это инструкция
для агента, а не бинарник.

## Как пользоваться графическим окном

Окно `asweep-desktop`, собранное по инструкции выше:

(скриншоты — на синтетическом демо-наборе данных)

![Предпросмотр: очевидный мусор отмечен, файлы «на усмотрение» — нет](assets/screenshots/desktop-preview.png)

| Харнесс | Сессии |
|---|---|
| ![Экран выбора харнесса](assets/screenshots/desktop-harness.png) | ![Список сессий OpenCode](assets/screenshots/desktop-sessions.png) |

![Подробности кандидата: путь, размер и причины](assets/screenshots/desktop-detail.png)

- **Слева** — шаги «Харнесс → Сессии → Категории → Предпросмотр → Итог», внизу —
  «История очисток», «Doctor» и «Выход».
- **Харнесс:** кликните по строке или нажмите `Enter`.
- **Сессии:** `Ctrl+F` — перейти в поиск. Чекбокс или `Space` отмечает сессию; кнопка
  «Выбрать все» / «Снять выбор» отмечает все видимые сессии. Галочка «Сабсессии» показывает
  подсессии, «Обновить» перечитывает список. Внизу можно указать рабочую область
  (необязательно) и нажать «Продолжить».
- **Категории:** клик по строке или `Space` переключает категорию, «Сканировать» — запуск.
- **Предпросмотр:** чекбокс или `Space` отмечает кандидата, «Подробнее» (или `D`) показывает
  путь, размер и причины. В шапке справа — кнопка «Выбрать все» / «Снять выбор» для всех
  кандидатов сразу. «Применить выбранное (N)» → подтверждение кнопкой «Применить» (или `y`);
  «Отмена» (или `n`) — передумать.
- **Итог:** карточки с числом файлов, каталогов, объёмом и процессами; команду отката можно
  скопировать одной кнопкой.
- **История очисток:** `Enter`/двойной клик — детали, «Восстановить» — вернуть транзакцию,
  «Удалить безвозвратно» — purge с подтверждением.
- **Doctor:** проверка окружения, кнопка «Обновить».

Клавиши: `↑/↓`, `Enter`, `Space`, `Esc`, `y`/`n` работают как в TUI; `Ctrl+F` — поиск;
одиночный клик по строке ставит курсор, двойной клик срабатывает как `Enter`. В
подтверждениях понимаются только `y`/`n`. Пока фокус в текстовом поле, клавиши печатают
текст, а не управляют списком.

Оформление — тихий графитовый «ночной верстак» с янтарным акцентом; в бинарник встроены
шрифты IBM Plex Sans/Mono (лицензия SIL OFL 1.1, `src/desktop/fonts/OFL.txt`) и иконка окна
из `assets/icon.svg`. Иконка нарисована как SVG и растрируется `scripts/render-icon.py`
в `icon.png`, `icon.ico` и `icon-64.rgba`.

## Как пользоваться: пошагово (TUI)

Запустите `asweep` без аргументов — откроется интерактивный экран (TUI) в терминале.
Стрелки — перемещение по списку, `Enter` — выбрать/дальше, `Esc` — назад.

1. **Харнесс (AI-агент).** Выберите из списка агент, после которого хотите убраться:
   OpenCode, Claude Code, Codex, DeepSeek Harness, Kimi, Antigravity, LM Studio Bionic.
   Нажмите `Enter`. Если нужного агента нет в списке, запустите `asweep doctor` — он
   подскажет, какие хранилища не найдены.
2. **Сессии.** Показаны сессии выбранного агента. Можно убрать одну или сразу несколько:
   - `Space` — отметить/снять сессию под курсором;
   - `a` — отметить все видимые (повторное нажатие — снять все);
   - `Enter` — продолжить. Если ничего не отмечено, берётся сессия под курсором;
   - `/` — поиск по названию/пути, `s` — показать или скрыть сабсессии,
     `o` — указать рабочую область вручную (если агент её не записал),
     `r` — обновить список.
3. **Категории.** `Space` включает и выключает категории, `Enter` запускает сканирование.
   По умолчанию включены `project`, `temp` и `processes`; `home` выключена — включайте её
   осознанно. Если у сессии нет рабочей области, категорию `project` можно задать через
   `o` на предыдущем шаге.
4. **Сканирование.** Идёт только чтение и анализ, файлы не меняются. `Esc` отменяет скан.
5. **Предпросмотр.** Здесь видно всё, что нашлось:
   - «Очевидный мусор» — отмечен заранее;
   - «На усмотрение» — не отмечен, пока вы сами не решите;
   - «Процессы» и «Работа агента (не трогаем)» — справочные строки.

   Управление: `Space` — отметить/снять кандидата, `a` — отметить всю секцию, `d` —
   подробности (путь, размер и почему файл попал в список), `Esc` — назад.
   Когда всё проверили, нажмите `Enter`, затем `y` — применить. Любая другая клавиша
   отменит подтверждение.
6. **Итог.** Показывается номер транзакции (`txnId`), сколько файлов, папок и процессов
   перемещено или пропущено. Чтобы вернуть всё обратно, выполните
   `asweep restore <txnId>`.

Если не хочется разбираться в деталях, можно почти везде нажимать `Enter`, а на
подтверждении — `y`. По умолчанию отмечен только «очевидный мусор», но перед `y` всё же
загляните в предпросмотр.

### Клавиши TUI

- **Выбор харнесса:** `↑/↓` или `j/k`, `Enter` — выбрать, `h` — история очисток, `q`/`Esc` — выход.
- **Сессии:** `Space` — отметить/снять, `a` — отметить все видимые (повторно — снять),
  `Enter` — далее, `/` — поиск, `s` — сабсессии, `o` — рабочая область, `r` — обновить,
  `Esc` — назад. Несколько сессий сканируются вместе и применяются одной транзакцией.
- **Категории:** `Space` — переключить, `Enter` — скан, `Esc` — назад.
- **Скан:** `Esc` — отмена (ничего не применяется).
- **Предпросмотр:** `Space` — переключить, `a` — вся секция, `d` — детали,
  `Enter` — подтверждение (`y` — применить, любая другая клавиша — отмена), `Esc` — назад.
- **Итог:** `Enter` — вернуться.
- **История:** `Enter` — детали, `r` — восстановить, `p` — удалить безвозвратно
  (с подтверждением).

Цвета отключаются через `NO_COLOR` или `--no-color`; `--ascii` (или `ui.ascii=true` в
конфиге) оставляет только ASCII-символы. `Ctrl+C` корректно выходит из TUI.

## Как отменить очистку и где всё лежит

- **Посмотреть транзакции:** `asweep history` (или «История очисток» в TUI/окне).
- **Вернуть всё из транзакции:** `asweep restore <txnId>`.
- **Вернуть один файл:** `asweep restore <txnId> --only путь/к/файлу`.
- **В TUI:** на первом экране нажмите `h` → выберите транзакцию → `r` (восстановить) или
  `p` (удалить безвозвратно, с подтверждением).
- **Удалить корзину навсегда:** `asweep purge` без `--yes` только показывает, что будет
  удалено; с `--yes` удаляет. Можно ограничить срок: `asweep purge --older-than 30d --yes`
  или конкретную транзакцию: `asweep purge --txn <txnId> --yes`.

Где asweep хранит свои данные (по умолчанию):

| Что | Windows | Linux / macOS |
|---|---|---|
| Корзина, журнал, сканы | `%USERPROFILE%\.local\share\asweep` | `~/.local/share/asweep` |
| Конфиг (`config.json`) | `%USERPROFILE%\.config\asweep` | `~/.config/asweep` |

Можно задать одну папку для всего: переменная окружения `ASWEEP_HOME` (тогда данные будут
в `ASWEEP_HOME/data`, конфиг — в `ASWEEP_HOME/config`). Отдельные переопределения:
`ASWEEP_DATA_DIR`, `ASWEEP_CONFIG_DIR`.

## Что asweep считает мусором

**Категории:**

- `project` (включена) — новые файлы и папки в рабочей области сессии, которых не было в
  git; файлы, созданные агентом по делу (tracked-файлы, существовавшие ранее), не трогаются.
- `temp` (включена) — мусор во временных папках.
- `home` (выключена) — файлы в домашней папке, которые явно упоминаются в истории сессии.
- `processes` (включена) — фоновые процессы, запущенные сессией. Процессы, найденные
  постфактум, всегда помечаются как «на усмотрение»; автоматически завершаются только
  потомки обёртки `asweep run`.

**Две группы кандидатов:**

- **«Очевидный мусор» (`obvious`)** — отмечен по умолчанию. Это то, что с большой
  уверенностью оставил агент и что безопасно переместить в корзину.
- **«На усмотрение» (`review`)** — не отмечен, пока вы не выберете его явно (в TUI/окне или
  флагом `--include-review` в CLI).

**Почему файл попал в список?** Нажмите `d` в TUI или «Подробнее» в окне — там будут путь,
размер, причины и доказательства из истории сессии. В git-репозитории постфактум-скан видит
untracked-файлы и пути из истории агента; gitignored-файлы попадают в список, только если
на них есть след в трейсе сессии.

Если файл не нужно трогать, добавьте его шаблон в `.asweepignore` в корне проекта (или
`rules.protect_patterns` в конфиге). `.asweepignore` только защищает — новых кандидатов он
не добавляет.

## CLI-команды

Для терминала и скриптов доступны обычные команды:

| Команда | Назначение |
|---|---|
| `asweep` / `asweep tui [--ascii]` | Интерактивный TUI |
| `list [--harness h] [--all] [--json]` | Сессии агентов (`--all` — с сабсессиями/архивом) |
| `adapters list [--json]` | Статус встроенных и внешних (sidecar) адаптеров |
| `scan [--harness h] [--session id[,id...]\|last] [--cwd dir] [--categories a,b] [--include-review] [--json]` | Скан без изменений (несколько сессий — через запятую или повтор `--session`) |
| `clean ... [--yes] [--include-review]` | Скан + применение; без `--yes` — dry-run |
| `run [--auto] [--review] [--no-clean] [--harness auto\|none\|id] [--json] -- <cmd...>` | Обёртка агента: baseline до запуска, скан после, затем предпросмотр; `--auto` сразу применяет obvious (`--review` добавляет review), `--no-clean` — только отчёт |
| `restore <txnId> [--only path] [--json]` | Восстановление из корзины |
| `history [--limit N] [--json]` | Список транзакций |
| `purge [--older-than 30d\|12h\|2w] [--txn id] [--yes] [--json]` | Безвозвратное удаление (без `--yes` в не-TTY — dry-run) |
| `doctor [--json]` | Проверка окружения |

Полезные рецепты:

```sh
asweep doctor                                     # проверить окружение
asweep list --harness opencode                    # посмотреть сессии OpenCode (read-only)
asweep scan --harness opencode --session last     # что найдено в последней сессии (read-only)
asweep clean --harness opencode --session last    # dry-run: что будет перемещено
asweep clean --harness opencode --session last --yes        # применить obvious-кандидатов
asweep scan --harness opencode --session ses_a,ses_b        # несколько сессий одним отчётом
asweep run -- opencode                            # обёртка: baseline → агент → скан
asweep history                                    # транзакции
asweep restore <txnId>                            # откатить транзакцию
asweep purge --older-than 30d --yes               # безвозвратно убрать старое из корзины
```

Общие флаги: `--json` (единый конверт `{ok, command, version, data, warnings}`), `--no-color`,
`--verbose`, `--quiet`, `--version`, `--help`.

**Коды выхода:** 0 — успех; 1 — ошибка выполнения; 2 — ошибка использования (неизвестный
харнесс/сессия/флаг); 3 — частичный успех (часть кандидатов пропущена); `run` возвращает код
агента (при сигнале — `128+n`).

Реальные хранилища агентов asweep **никогда не изменяет**: SQLite открывается только
`SQLITE_OPEN_READ_ONLY`, JSONL/zstd — только на чтение.

## Модель безопасности

- **Deny-список** применяется всегда и не ослабляется конфигом: корни дисков, home/temp
  сами по себе, `.git`, хранилища агентов, системные каталоги Windows/POSIX, а также
  собственная папка данных/конфига asweep.
- Симлинки и джанкшены никогда не считаются кандидатами; реальный путь кандидата обязан
  лежать внутри разрешённого корня (рабочая область / temp / пути из трейса), иначе —
  предупреждение `outside-root`.
- **Проверка перед перемещением:** для файла сверяются размер и время изменения, для папки —
  снимок дерева. Если что-то изменилось после скана — кандидат пропускается
  (`changed-since-scan`). Занятый файл пропускается (`skipped: locked`), чужие процессы не
  убиваются. Работа агента (tracked-файлы git, существовавшие ранее файлы) не трогается.
- Кандидаты «на усмотрение» (`review`) применяются только по явному выбору
  (`--include-review` или отметка в TUI/окне); доказательство только по времени изменения
  никогда не даёт статус «очевидно».
- Применение очистки во время активного `run` запрещено; ошибки чистки не маскируют код
  выхода агента.

## Настройка

Файл `<configDir>/config.json` (все поля необязательны, JSON с понятными ошибками при
неверных типах):

```json
{
  "categories": { "project": true, "temp": true, "home": false, "processes": true },
  "quarantine": { "auto_purge_after_days": 30 },
  "scan": { "max_walk_entries": 150000, "max_walk_ms": 8000 },
  "temp": { "max_entries": 20000 },
  "rules": { "extra_garbage_patterns": [], "protect_patterns": [], "extra_temp_dirs": [] },
  "adapters": { "timeout_ms": 20000 },
  "ui": { "ascii": false }
}
```

- `rules.extra_garbage_patterns` — дополнительные шаблоны мусора (glob).
- `rules.protect_patterns` — что никогда не трогать.
- `rules.extra_temp_dirs` — дополнительные temp-папки.
- `adapters.timeout_ms` — таймаут внешних адаптеров.
- `ui.ascii` — только ASCII-символы в TUI.

В проекте можно создать `.asweepignore` (glob-синтаксис) — это только защита, кандидатов
он не добавляет. Пути данных и конфига переопределяются переменными `ASWEEP_HOME`,
`ASWEEP_DATA_DIR`, `ASWEEP_CONFIG_DIR`.

## Сборка из исходников

Нужен Rust stable ≥ 1.85 (`rust-toolchain.toml` фиксирует канал).

```sh
cargo build --release                                          # target/release/asweep (+ agentsweep)
cargo build --release --features desktop --bin asweep-desktop  # опциональное окно (eframe/egui)
cargo test --locked --all-targets                              # тесты
cargo test --locked --features desktop                         # + тесты desktop
cargo build --release --example asweep-adapter-fsnotes         # пример внешнего адаптера
```

На Windows
при сборке рекомендуется toolchain MSVC (`stable-x86_64-pc-windows-msvc`). Для GNU-тулчейна
нужен `dlltool.exe` и `windres.exe` в `PATH` (например, из `C:\mingw64\bin`). На Linux для
desktop-версии нужны GTK 3 dev-пакеты: `sudo apt-get install libgtk-3-dev` (Debian/Ubuntu).

Тесты (`cargo test`) работают только во временных каталогах и не затрагивают реальные
хранилища агентов. Они покрывают классификацию мусора, пути и deny-список, чтение
JSONL/zstd, адаптеры на синтетических фикстурах, sidecar-контракт, quarantine
apply → restore → purge, `changed-since-scan`/`locked`, редьюсер TUI, рендер TUI, слияние
отчётов нескольких сессий, полный CLI-цикл и `run` с фейковым агентом. `cargo test` без
`--all-targets` не собирает пример адаптера; интерактивный smoke-прогон TUI в автоматические
тесты не входит.

## Адаптеры и sidecar-протокол

Встроенные адаптеры:

- `opencode` — SQLite V2 (`session_v2/session_message/session_part`) + V1 fallback;
- `claude-code`;
- `codex` — включая «paginated» rollout;
- `deepseek-harness` — streaming zstd, выбирается максимальная `session.vN`;
- `kimi`;
- `antigravity`;
- `lm-studio` — LM Studio Bionic: проектные SQLite
  `apps/bionic/projects/*/.internal/ng-sessions.sqlite` (read-only), файловые операции из
  `global_checkpoint_log` с fallback на tool-call'ы.

Хранилища ищутся в стандартных каталогах; переопределения: `OPENCODE_DB`,
`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `DSH_HOME`, `KIMI_SHARE_DIR`, `LMSTUDIO_HOME` (для
LM Studio также учитывается `~/.lmstudio-home-pointer`).

Внешний адаптер — исполняемый файл `asweep-adapter-<id>` (`.exe/.cmd/.bat` на Windows, `+x`
на POSIX) в каталоге `<configDir>/adapters`:

1. `asweep-adapter-x --describe` → JSON `{apiVersion, id, displayName?, capabilities}`
   (таймаут 5 с);
2. `asweep-adapter-x list` → JSON-массив сессий;
3. `asweep-adapter-x read <sessionId>` → JSON трейса (`file_ops`/`commands`/`window`/`final_text`).

Ответы ограничены 64 МиБ; битый JSON или таймаут — ошибка только этого адаптера. Рабочий
пример: `examples/adapters/fs-notes` (`cargo run --example asweep-adapter-fsnotes`).

## Замеры

Скрипты: `scripts/measure.ps1` (Windows), `scripts/measure.sh` (Linux/macOS). Фактические
результаты release-сборки (Windows x64, `opt-level="s"`, LTO, stripped, 1 CPU-поток сборки;
лучший из 3 замеров `scripts/measure.ps1 -Reps 3`):

| Сценарий | Цель | Потолок | Факт | Статус |
|---|---|---|---|---|
| Холодный старт `--help` | ≤ 15 мс | 40 мс | **12 мс** (среднее 17,6 мс) | цель достигнута |
| Пик RSS `--help` | ≤ 5 МБ | 10 МБ | **3,6 МБ** | цель достигнута |
| `run` idle RSS | ≤ 8 МБ | 15 МБ | 13,2 МБ | в потолке, выше цели |
| `run` idle CPU | ≈ 0% | < 0,3% | **0%** | цель достигнута |
| Пик RSS `scan` (типичный) | ≤ 25 МБ | 40 МБ | **21,9 МБ** | цель достигнута |
| Время `scan` (OpenCode, БД ~250 МБ) | ≤ 0,7 с | 2 с | **0,45 с** | цель достигнута |
| Размер бинарника | ≤ 7 МБ | 10 МБ | **3,05 МБ** | цель достигнута |

Оговорки:

- Замеры `scan` сделаны на типичном репозитории (несколько сотен кандидатов). На
  репозитории без `.gitignore`, где `target/` (тысячи файлов, ~3 ГБ) числится untracked,
  постфактум-скан честно перечисляет их как `review`-кандидатов: ~4,6 с и ~64 МБ RSS.
  Добавляйте `/target/` в `.gitignore`.
- Среднее время `--help` включает шум запуска процессов PowerShell; лучший результат — 12 мс.
- Цифры зависят от машины и содержимого сессий; актуальные значения дают
  `scripts/measure.ps1 -Reps 3` / `scripts/measure.sh`.
- Худший случай (baseline 100k файлов + БД ~1 ГБ) на машине разработки не воспроизводился.
- Отдельный desktop-бинарник весит больше (встроенные шрифты и egui) — таблица выше про CLI/TUI.

## Ограничения

- Мультивыбор сессий работает в пределах одного харнесса; сессии разных харнессов
  сканируются по отдельности.
- Постфактум-процессы всегда «на усмотрение»; автоматически завершаются только потомки
  обёртки `asweep run`.
- В git-репозитории постфактум-скан видит только untracked и пути из трейса; gitignored
  файлы — только если на них есть след в трейсе.
- `run --json` наследует stdio агента (по замыслу), поэтому stdout агента смешивается с
  итоговым JSON-конвертом; парсите последний JSON-блок.
- Основная разработка и замеры — Windows x64; Linux/macOS проверяются в CI.
- Нет сети, телеметрии, демонов и async-рантаймов (осознанно).

## Участие и безопасность

- [CONTRIBUTING.md](CONTRIBUTING.md) — как собрать, прогнать тесты и прислать PR.
- [SECURITY.md](SECURITY.md) — как сообщить об уязвимости или потенциальной потере данных.
- [CHANGELOG.md](CHANGELOG.md) — история версий.

## Лицензия

MIT — см. [LICENSE](LICENSE).
