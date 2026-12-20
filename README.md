# asweep (agentsweep)

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)

**English** · [README.en.md](README.en.md)

Один нативный CLI/TUI-бинарник на Rust, который после работы агентского харнесса
(OpenCode, Claude Code, Codex, DeepSeek Harness, Kimi, Antigravity) находит и убирает
оставленный мусор: временные файлы в проекте, temp, пути в домашней папке из трейса сессии,
зависшие фоновые процессы. Подтверждённое перемещается в собственную «корзину»
(quarantine) с журналом, восстановлением и безвозвратным purge.

> asweep — инструмент с реальным удалением файлов. Сначала смотрите dry-run/предпросмотр,
> `review`-кандидаты применяются только по явному выбору (`--include-review` или выбор в TUI).

## Скачать готовый бинарник

Готовые сборки публикуются в [GitHub Releases](https://github.com/anvarkk/asweep/releases):

| Платформа | Файл |
|---|---|
| Windows x64 | `asweep-<версия>-x86_64-pc-windows-msvc.zip` (`asweep.exe`, `agentsweep.exe`) |
| Linux x64 | `asweep-<версия>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon | `asweep-<версия>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `asweep-<версия>-x86_64-apple-darwin.tar.gz` |

Распакуйте архив и запустите `asweep` — Rust и Node не нужны. В Windows двойной клик по
`asweep.exe` открывает интерактивный TUI; из терминала — `.\asweep.exe` (или `./asweep` в
PowerShell после добавления каталога в `PATH`). На Linux/macOS при необходимости сделайте
файлы исполняемыми: `chmod +x asweep agentsweep`.

Контрольные суммы лежат рядом с архивами в `SHA256SUMS.txt`:

```sh
sha256sum -c SHA256SUMS.txt                # Linux
shasum -a 256 -c SHA256SUMS.txt            # macOS
```

```powershell
Get-FileHash .\asweep-*.zip -Algorithm SHA256   # Windows PowerShell — сверить с SHA256SUMS.txt
```

Первый запуск: `asweep doctor` покажет окружение и найденные адаптеры, `asweep` откроет TUI.
TUI-скан ничего не меняет до подтверждения в предпросмотре (`review`-кандидаты по умолчанию
не выбраны).

## Сборка

Требуется Rust stable (≥ 1.85; `rust-toolchain.toml` пинит канал).

```sh
cargo build --release          # target/release/asweep.exe (+ agentsweep.exe — тот же бинарник)
cargo build --release --features desktop --bin asweep-desktop   # опциональное GUI (eframe/egui)
cargo test                     # юнит-, контрактные и интеграционные тесты (все в temp-каталогах)
cargo test --all-targets       # + сборка/проверка examples
cargo build --release --example asweep-adapter-fsnotes   # пример внешнего адаптера
```

На Windows рекомендуется toolchain MSVC (`stable-x86_64-pc-windows-msvc`). При сборке на
GNU-тулчейне (`stable-x86_64-pc-windows-gnu`) для `getrandom` нужен `dlltool.exe` в `PATH`
(например, из `C:\mingw64\bin`).

## Desktop GUI (опционально)

Нативное окно на `eframe/egui` собирается отдельной фичей `desktop`; обычная CLI-сборка
его не компилирует:

```sh
cargo build --release --features desktop --bin asweep-desktop
./target/release/asweep-desktop          # Windows: .\target\release\asweep-desktop.exe
```

В окне доступны те же шаги, что и в TUI: выбор харнесса, поиск и мультивыбор сессий
(включая сабсессии), рабочая область, категории, скан в фоновом потоке с отменой,
предпросмотр с подтверждением, итог, история очисток, восстановление, purge и Doctor.
GUI использует тот же редьюсер состояний и `asweep_lib`; правила read-only и безопасности
для хранилищ харнессов не меняются. В release-сборке на Windows консольное окно не
открывается.

Оформление — тихий графитовый «ночной верстак» с одним янтарным акцентом; в бинарник
встроены шрифты IBM Plex Sans/Mono (лицензия SIL OFL 1.1, `src/desktop/fonts/OFL.txt`).
Клавиши: `↑`/`↓`, `Enter`, `Space`, `Esc`, `y`/`n` работают как в TUI, `Ctrl+F` переводит
фокус в поиск сессий; клик по строке ставит курсор, чекбокс переключает отметку, двойной
клик срабатывает как `Enter`.

## Быстрый старт

```sh
asweep doctor                              # проверка окружения: папки, права, адаптеры, git
asweep                                     # интерактивный TUI: харнесс → сессия → категории → скан
asweep-desktop                             # то же в отдельном окне (после сборки с --features desktop)
asweep list --harness opencode             # список сессий OpenCode (read-only)
asweep scan --harness opencode --session last          # постфактум-скан последней сессии
asweep scan --harness opencode --session ses_a,ses_b   # скан нескольких сессий одним отчётом
asweep clean --harness opencode --session last         # dry-run: что будет перемещено
asweep clean --harness opencode --session last --yes   # применить obvious-кандидатов
asweep run -- opencode                     # обёртка: baseline → агент → скан → чистка
asweep restore <txnId>                     # откат транзакции из quarantine
asweep history                             # список транзакций
asweep purge                               # dry-run удаления старого из quarantine
```

Реальные хранилища харнессов asweep **никогда не пишет**: SQLite открывается только
`SQLITE_OPEN_READ_ONLY`, JSONL/zstd — только на чтение.

## Команды и флаги

| Команда | Назначение |
|---|---|
| `asweep` / `asweep tui [--ascii]` | Интерактивный TUI |
| `list [--harness h] [--all] [--json]` | Сессии харнессов (`--all` — с сабсессиями/архивом) |
| `adapters list [--json]` | Статус встроенных и внешних (sidecar) адаптеров |
| `scan [--harness h] [--session id[,id...]\|last] [--cwd dir] [--categories a,b] [--include-review] [--json]` | Скан без изменений (несколько сессий — через запятую или повтор `--session`) |
| `clean ... [--yes] [--include-review]` | Скан + применение; без `--yes` — dry-run |
| `run [--auto] [--review] [--no-clean] [--harness auto\|none\|id] [--json] -- <cmd...>` | Обёртка агента |
| `restore <txnId> [--only path] [--json]` | Восстановление из quarantine |
| `history [--limit N] [--json]` | Транзакции |
| `purge [--older-than 30d\|12h\|2w] [--txn id] [--yes] [--json]` | Безвозвратное удаление (без `--yes` в не-TTY — dry-run) |
| `doctor [--json]` | Проверка окружения |

Общие флаги: `--json` (единый конверт `{ok, command, version, data, warnings}`),
`--no-color`, `--verbose`, `--quiet`, `--version`, `--help`.

**Exit-коды:** 0 — успех; 1 — ошибка выполнения; 2 — ошибка использования (неизвестный
харнесс/сессия/флаг); 3 — частичный успех (часть кандидатов пропущена); `run` возвращает
exit code агента (сигнал → `128+n`).

**Категории:** `project` (вкл. по умолчанию), `temp` (вкл.), `home` (выкл.), `processes`
(вкл.). Если ни у одной из выбранных сессий нет `cwd`, категория `project` недоступна без `--cwd`.

## TUI: клавиши

- **Выбор харнесса:** `↑/↓` или `j/k`, `Enter` — выбрать, `h` — история очисток,
  `q`/`Esc` — выход.
- **Сессии:** `Space` — отметить/снять несколько сессий, `a` — отметить все видимые (повторно —
  снять); `Enter` — выбрать отмеченные (если ничего не отмечено — сессию под курсором);
  `/` — поиск по заголовку/пути (ввод фиксируется Enter); `s` — показать/скрыть сабсессии;
  `o` — изменить рабочую область; `r` — обновить; `Esc` — назад. Несколько сессий сканируются
  вместе и применяются одной транзакцией.
- **Категории:** `Space` — переключить, `Enter` — скан, `Esc` — назад.
- **Скан:** прогресс; `Esc` — отмена (ничего не применяется).
- **Предпросмотр:** `Space` — переключить кандидата; `a` — вся секция; `d` — детали
  (путь/размер/evidence); `Enter` — подтверждение `[y/N]`; `Esc` — назад.
- **Итог:** txnId, что перемещено/остановлено/пропущено; подсказка `asweep restore <txnId>`.
- **История:** `Enter` — детали; `r` — восстановить; `p` — purge с подтверждением.

Цвета отключаются через `NO_COLOR` или `--no-color`; `ui.ascii=true`/`--ascii` — только
ASCII-глифы (`[x]`, `[ ]`, `>`). Ctrl+C корректно выходит из raw-режима, детей не бросает.

## Адаптеры и sidecar-протокол

Встроенные: `opencode` (SQLite V2 `session_v2/session_message/session_part` + V1 fallback),
`claude-code`, `codex` (включая «paginated» rollout), `deepseek-harness` (streaming zstd,
выбор максимальной `session.vN`), `kimi`, `antigravity`, `lm-studio` (LM Studio Bionic:
проектные SQLite `apps/bionic/projects/*/.internal/ng-sessions.sqlite`, read-only; файловые
операции из `global_checkpoint_log` с fallback на tool-call'ы). Хранилища ищутся в стандартных
корнях; переопределения: `OPENCODE_DB`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `DSH_HOME`,
`KIMI_SHARE_DIR`, `LMSTUDIO_HOME` (для LM Studio также учитывается `~/.lmstudio-home-pointer`).

Внешний адаптер — исполняемый файл `asweep-adapter-<id>` (`.exe/.cmd/.bat` на Windows,
`+x` на POSIX) в каталоге `<configDir>/adapters`:

1. `asweep-adapter-x --describe` → JSON `{apiVersion, id, displayName?, capabilities}`
   (таймаут 5 с);
2. `asweep-adapter-x list` → JSON-массив сессий;
3. `asweep-adapter-x read <sessionId>` → JSON трейса (file_ops/commands/window/final_text).

Ответы ограничены 64 МиБ; битый JSON или таймаут — ошибка только этого адаптера.
Рабочий пример: `cargo run --example asweep-adapter-fsnotes` (см. `examples/adapters/fs-notes`).

## Модель безопасности

- **Deny-список** применяется всегда и не ослабляется конфигом: корни дисков,
  home/temp сами по себе, `.git`, хранилища харнессов, системные каталоги Windows/POSIX,
  а также собственная папка данных/конфига asweep.
- Симлинки и джанкшены никогда не кандидаты; realpath кандидата обязан лежать внутри
  разрешённого корня (workspace / temp / trace-пути дома), иначе — `outside-root` warning.
- **Revalidation перед перемещением**: файл — size+mtime, папка — снимок дерева;
  расхождение → `changed-since-scan`. Занятый файл → `skipped: locked` (чужие процессы не
  убиваются). Работа агента (tracked-файлы git, существовавшие ранее файлы) не трогается.
- `review`-кандидаты применяются только с явным выбором (`--include-review`, выбор в TUI);
  mtime-only доказательство никогда не даёт `obvious`.
- Применение к активному `run` запрещено; ошибки чистки не маскируют exit code агента.

## Конфиг и ignore

`<configDir>/config.json` (JSON, ручная валидация с понятными ошибками): категории по
умолчанию, `quarantine.autoPurgeAfterDays`, лимиты обхода (`maxWalkEntries`, `maxWalkMs`),
таймаут адаптеров, `rules.extraGarbagePatterns/protectPatterns/extraTempDirs`, `ui.ascii`.
В проекте — `.asweepignore` (glob-синтаксис; только защита, кандидатов не добавляет).

Пути можно переопределить переменными окружения: `ASWEEP_DATA_DIR`, `ASWEEP_CONFIG_DIR`,
`ASWEEP_HOME`.

## Замеры

Скрипты: `scripts/measure.ps1` (Windows), `scripts/measure.sh` (Linux/macOS).
Фактические результаты release-сборки (Windows x64, `opt-level="s"`, LTO, stripped, 1 CPU-поток
сборки; лучший из 3 замеров `scripts/measure.ps1 -Reps 3`):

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

- Замеры `scan` сделаны на типичном репозитории (несколько сотен кандидатов). На репозитории
  без `.gitignore`, где `target/` (тысячи файлов, ~3 ГБ) числится untracked, постфактум-скан
  честно перечисляет их как `review`-кандидатов: ~4,6 с и ~64 МБ RSS (в пределах потолка
  худшего случая по памяти, но дольше 2 с). Добавляйте `/target/` в `.gitignore`.
- Среднее время `--help` включает шум запуска процессов PowerShell; лучший результат — 12 мс.
- Цифры зависят от машины и содержимого сессий; актуальные значения даёт
  `scripts/measure.ps1 -Reps 3` / `scripts/measure.sh`.
- Худший случай (baseline 100k файлов + БД ~1 ГБ) на машине разработки не воспроизводился.

## Тесты

`cargo test` (143 теста: 122 юнит-, 13 CLI- и 8 интеграционных) покрывает: классификацию
(таблица evidence→confidence), канонизацию путей и deny-список, tolerant JSONL/zstd (одно- и
многокадровый), парсер apply_patch, mentions в финальном ответе, матчинг команд,
`--older-than`, встроенные адаптеры на синтетических фикстурах (SQLite OpenCode строится в
тесте через rusqlite), sidecar-контракт (битые/дублирующие id, ошибки и таймауты), temp-скан
(вложенные корни, workspace внутри temp, собственные данные), baseline/diff/git, quarantine
apply→restore→purge, changed-since-scan, locked, конфликты восстановления, reconcile после
обрыва, редьюсер состояния TUI (включая мультивыбор сессий и пограничные случаи поиска),
рендер TUI через `TestBackend` (маркеры и счётчик выбранных, пояснение выключенного
`project`, предпросмотр), слияние отчётов нескольких сессий (дедуп, объединение evidence,
разные рабочие области), полный CLI-цикл на собранном бинарнике (exit-коды 0/1/2/3, JSON без
ANSI, `--session a,b` для `scan`/`clean`, дубли селекторов, общий файл из двух сессий,
неизвестный селектор) и `run` с fake-agent (проброс exit code, чистка obvious, фоновый
потомок).
Все тесты работают в temp-каталогах; реальные хранилища не затрагиваются.

Чего пока нет в автоматических тестах: интерактивный smoke-прогон TUI; `cargo test` без
`--all-targets` не собирает пример адаптера.

## Ограничения MVP

- Мультивыбор сессий (TUI и `--session a,b`) работает в пределах одного харнесса; сессии
  разных харнессов сканируются по отдельности.
- Постфактум-процессы всегда `review`; автоматически завершаются только потомки обёртки.
- В git-репозитории постфактум-скан видит только untracked и trace-пути (gitignored файлы —
  только через трейс).
- `run --json` наследует stdio агента (по замыслу), поэтому stdout агента смешивается с
  итоговым JSON-конвертом; парсите последний JSON-блок.
- `run` idle RSS (13 МБ) выше цели 8 МБ, но в пределах потолка 15 МБ.
- Основная разработка и замеры — Windows x64; Linux/macOS проверяются в CI.
- Нет сети, телеметрии, демонов и async-рантаймов (осознанно).

## Участие и безопасность

- [CONTRIBUTING.md](CONTRIBUTING.md) — как собрать, прогнать тесты и прислать PR.
- [SECURITY.md](SECURITY.md) — как сообщить об уязвимости или потенциальной потере данных.
- [CHANGELOG.md](CHANGELOG.md) — история версий.

## Лицензия

MIT — см. [LICENSE](LICENSE).
