use clap::Parser;
use factory_daemon::cli::{DaemonCommand, RunArgs, run_daemon_cli};

#[derive(Debug, Parser)]
#[command(
    name = "factoryd",
    version,
    about = "aifragments-factory Coordinator Daemon (run | start | stop | status | logs)",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<DaemonCommand>,

    #[command(flatten)]
    run_args: RunArgs,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let command = cli.command.unwrap_or(DaemonCommand::Run(cli.run_args));
    run_daemon_cli(command, Vec::new()).await
}
