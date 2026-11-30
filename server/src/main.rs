mod admin;
mod billing;
mod config;
mod db;
mod email;
mod error;
mod plans;
mod ratelimit;
mod routes;
mod security;
mod state;
mod usage;
mod validation;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::state::ServerState;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        args.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        println!("{}", admin::usage());
        return;
    }

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("Configuration error: {message}");
            std::process::exit(1);
        }
    };
    let pool = match db::connect(&config.database_url).await {
        Ok(pool) => pool,
        Err(error) => {
            eprintln!("Could not open the database: {error}");
            std::process::exit(1);
        }
    };

    if !args.is_empty() {
        match admin::run(&pool, &args).await {
            Ok(message) => println!("{message}"),
            Err(message) => {
                eprintln!("{message}");
                std::process::exit(1);
            }
        }
        return;
    }

    let http = reqwest::Client::builder()
        .user_agent(concat!("solis-server/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .build()
        .expect("http client");
    let port = config.port;
    log_capabilities(&config);
    let state = Arc::new(ServerState {
        db: pool.clone(),
        config,
        http,
        in_flight: Mutex::new(HashMap::new()),
        paypal_token: tokio::sync::Mutex::new(None),
        crypto_coins: tokio::sync::Mutex::new(None),
        limiter: ratelimit::RateLimiter::default(),
    });

    let maintenance = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15 * 60));
        loop {
            interval.tick().await;
            maintenance.limiter.prune();
            if let Err(error) = db::purge_expired(&pool).await {
                tracing::warn!("cleanup failed: {error}");
            }
        }
    });

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .expect("bind port");
    tracing::info!("Solis server listening on port {port}");
    axum::serve(listener, routes::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server");
}

fn log_capabilities(config: &Config) {
    let flag = |enabled: bool| if enabled { "on" } else { "off" };
    tracing::info!(
        "card/Apple Pay/Google Pay: {} · PayPal: {} · crypto: {} · email: {} · usage share: {:.0}%",
        flag(config.stripe.is_some()),
        flag(config.paypal.is_some()),
        flag(config.nowpayments.is_some()),
        flag(config.smtp.is_some()),
        config.usage_share * 100.0
    );
}

async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = interrupt => {}
        _ = terminate => {}
    }
}
