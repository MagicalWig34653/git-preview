use git_preview::{config::Config, server, token};
use std::net::SocketAddr;

#[tokio::main]
async fn main() {
    // started by Git as GIT_ASKPASS: print the answer and nothing else
    if let Ok(origin) = std::env::var(token::ORIGIN_VAR) {
        askpass(&origin);
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let config = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration error: {e}");
            std::process::exit(2);
        }
    };
    let listen = config.listen.clone();
    let app = match server::app(config).await {
        Ok(a) => a,
        Err(e) => {
            eprintln!("startup error: {e}");
            std::process::exit(1);
        }
    };
    let listener = tokio::net::TcpListener::bind(&listen).await.expect("bind LISTEN");
    tracing::info!("listening on {listen}");
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown())
        .await
        .expect("server");
}

fn askpass(origin: &str) -> ! {
    let prompt = std::env::args().nth(1).unwrap_or_default();
    let read = || token::read(std::env::var_os("GIT_TOKEN_FILE").unwrap_or_default().as_ref());
    match token::answer(&prompt, origin, read) {
        Some(a) => {
            println!("{a}");
            std::process::exit(0);
        }
        None => std::process::exit(1),
    }
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
