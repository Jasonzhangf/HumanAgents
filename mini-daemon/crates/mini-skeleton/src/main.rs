use mini_skeleton::cli::{run_cli, CliArgs};

#[tokio::main]
async fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match CliArgs::parse(raw) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("[humanagent-mini] argument error: {}", err);
            std::process::exit(2);
        }
    };
    if let Err(err) = run_cli(args).await {
        eprintln!("[humanagent-mini] error: {}", err);
        std::process::exit(1);
    }
}
