use clap::{Parser, ValueEnum};
use factory_tui::{DEFAULT_DAEMON_URL, ThemeKind, TuiRunOptions, run_tui};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliTheme {
    Macchiato,
    Latte,
}

impl From<CliTheme> for ThemeKind {
    fn from(value: CliTheme) -> Self {
        match value {
            CliTheme::Macchiato => ThemeKind::Macchiato,
            CliTheme::Latte => ThemeKind::Latte,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "factory-tui",
    version,
    about = "Native Ratatui terminal cockpit for aifragments-factory"
)]
struct Cli {
    /// Base URL of the running factoryd coordinator daemon
    #[arg(long, default_value = DEFAULT_DAEMON_URL)]
    url: String,

    /// Boot in standalone --demo mode with deterministic in-memory fixtures (no factoryd required)
    #[arg(long)]
    demo: bool,

    /// Initial Catppuccin flavor (`t` toggles at runtime)
    #[arg(long, value_enum, default_value_t = CliTheme::Macchiato)]
    theme: CliTheme,

    /// Fallback snapshot poll interval in milliseconds (SSE pushes instant updates when connected)
    #[arg(long, default_value_t = 5000)]
    poll_ms: u64,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    run_tui(TuiRunOptions {
        url: cli.url,
        demo: cli.demo,
        theme: cli.theme.into(),
        poll_ms: cli.poll_ms,
        no_color,
    })
    .await
}
