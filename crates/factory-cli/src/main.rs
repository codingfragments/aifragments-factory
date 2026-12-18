use clap::Parser;
use factory_cli::{FactoryCli, dispatch};

#[tokio::main]
async fn main() {
    let cli = FactoryCli::parse();
    match dispatch(cli).await {
        Ok(code) => {
            if code != 0 {
                std::process::exit(code);
            }
        }
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    }
}
