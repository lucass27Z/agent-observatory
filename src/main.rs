mod domain;
mod telemetry;
mod web;

use std::{env, path::PathBuf};

use domain::AppState;

struct Options {
    otel_file: Option<PathBuf>,
    workspace: PathBuf,
    port: u16,
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("agent-observatory: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = parse_args()?;
    let state = AppState::new(options.workspace.canonicalize()?);
    if let Some(path) = options.otel_file {
        telemetry::start_reader(path, state.clone());
    }

    let app = web::router(state);
    let address = format!("127.0.0.1:{}", options.port);
    let listener = tokio::net::TcpListener::bind(&address).await?;
    println!("Agent Observatory: http://{address}");
    axum::serve(listener, app).await?;
    Ok(())
}

fn parse_args() -> Result<Options, Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut otel_file = None;
    let mut workspace = env::current_dir()?;
    let mut port = 4173;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--otel-file" => {
                otel_file = Some(PathBuf::from(
                    args.next().ok_or("--otel-file needs a path")?,
                ));
            }
            "--workspace" => {
                workspace = PathBuf::from(args.next().ok_or("--workspace needs a path")?)
            }
            "--port" => port = args.next().ok_or("--port needs a number")?.parse()?,
            "--help" | "-h" => {
                println!(
                    "Usage: agent-observatory [--otel-file PATH] [--workspace PATH] [--port PORT]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    Ok(Options {
        otel_file,
        workspace,
        port,
    })
}
