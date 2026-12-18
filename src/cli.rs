use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "asweep",
    version,
    about = "Найти и убрать мусор, оставленный агентскими харнессами",
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Без цветов (дублирует NO_COLOR)
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Подробные сообщения в stderr
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Минимум вывода
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Интерактивный режим (TUI)
    Tui {
        /// Только ASCII-глифы
        #[arg(long)]
        ascii: bool,
    },
    /// Список сессий харнессов
    List {
        #[arg(long)]
        harness: Option<String>,
        /// Включая сабсессии и архивные
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Статус адаптеров харнессов
    Adapters {
        #[command(subcommand)]
        command: AdaptersCommand,
    },
    /// Скан без изменений
    Scan {
        #[arg(long)]
        harness: Option<String>,
        /// Сессия: id, однозначный префикс или `last`; можно несколько через запятую или повторять флаг
        #[arg(long, value_delimiter = ',')]
        session: Vec<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, value_delimiter = ',')]
        categories: Option<Vec<String>>,
        /// Включить review-кандидатов в отчёт
        #[arg(long)]
        include_review: bool,
        #[arg(long)]
        json: bool,
    },
    /// Скан + применение (без --yes — dry-run)
    Clean {
        #[arg(long)]
        harness: Option<String>,
        /// Сессия: id, однозначный префикс или `last`; можно несколько через запятую или повторять флаг
        #[arg(long, value_delimiter = ',')]
        session: Vec<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, value_delimiter = ',')]
        categories: Option<Vec<String>>,
        /// Применять и review-кандидатов
        #[arg(long)]
        include_review: bool,
        /// Применить без интерактива
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Обёртка: baseline → агент → скан → чистка
    Run {
        #[arg(long)]
        harness: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Применить obvious без TUI
        #[arg(long)]
        auto: bool,
        /// Разрешить review в --auto
        #[arg(long)]
        review: bool,
        /// Только скан и отчёт
        #[arg(long)]
        no_clean: bool,
        #[arg(long)]
        json: bool,
        /// Команда агента (всё после `--`)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },
    /// Восстановить из quarantine
    Restore {
        txn_id: String,
        #[arg(long)]
        only: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Список транзакций
    History {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Безвозвратное удаление из quarantine
    Purge {
        #[arg(long)]
        older_than: Option<String>,
        #[arg(long)]
        txn: Option<String>,
        #[arg(short, long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Проверка окружения
    Doctor {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum AdaptersCommand {
    /// Статус встроенных и внешних адаптеров
    List {
        #[arg(long)]
        json: bool,
    },
}

/// Parse `--categories` values into the canonical category list; unknown → usage error.
pub fn parse_categories(values: &[String]) -> Result<Vec<crate::model::Category>, String> {
    let mut out = Vec::new();
    for v in values {
        match v.trim() {
            "project" => out.push(crate::model::Category::Project),
            "temp" => out.push(crate::model::Category::Temp),
            "home" => out.push(crate::model::Category::Home),
            "processes" => out.push(crate::model::Category::Processes),
            other => return Err(format!("неизвестная категория `{}` (ожидается project|temp|home|processes)", other)),
        }
    }
    Ok(out)
}
