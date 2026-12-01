mod admin;
mod billing;
mod catalog;
mod cli;
mod client;
mod config;
mod db;
mod email;
mod error;
mod events;
mod maintenance;
mod pages;
mod plans;
mod ratelimit;
mod routes;
mod security;
mod state;
mod usage;
mod validation;
mod web_session;
mod workspace;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
        println!("{}", cli::usage());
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
        match cli::run(&pool, &config, &args).await {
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
    let price_ids = config.stripe.as_ref().map(|stripe| {
        [
            ("basic", stripe.price_basic.clone()),
            ("enterprise", stripe.price_enterprise.clone()),
        ]
    });
    let paypal_ids = config.paypal.as_ref().map(|paypal| {
        [
            ("basic", paypal.plan_basic.clone()),
            ("enterprise", paypal.plan_enterprise.clone()),
        ]
    });
    if let Err(error) = catalog::sync_provider_ids(
        &pool,
        price_ids.as_ref().map(|ids| ids.as_slice()).unwrap_or(&[]),
        paypal_ids.as_ref().map(|ids| ids.as_slice()).unwrap_or(&[]),
    )
    .await
    {
        eprintln!("Could not link plans to payment providers: {error}");
        std::process::exit(1);
    }
    let catalog = match catalog::Catalog::load(&pool, config.usage_share).await {
        Ok(catalog) => catalog,
        Err(error) => {
            eprintln!("Could not load plans and models: {error}");
            std::process::exit(1);
        }
    };
    bootstrap_admin(&pool, &config).await;
    let port = config.port;
    log_capabilities(&config, &catalog).await;
    let state = Arc::new(ServerState {
        db: pool.clone(),
        config,
        http,
        in_flight: Mutex::new(HashMap::new()),
        paypal_token: tokio::sync::Mutex::new(None),
        crypto_coins: tokio::sync::Mutex::new(None),
        downloads: tokio::sync::Mutex::new(None),
        limiter: ratelimit::RateLimiter::default(),
        catalog,
        started_at: Instant::now(),
        generations: workspace::generations::GenerationRegistry::default(),
        extractions: std::sync::Arc::new(tokio::sync::Semaphore::new(2)),
    });
    match workspace::repositories::messages::mark_interrupted(&state.db).await {
        Ok(0) => {}
        Ok(count) => tracing::info!("marked {count} unfinished replies as stopped"),
        Err(error) => tracing::warn!("could not tidy unfinished replies: {error}"),
    }

    let maintenance = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15 * 60));
        loop {
            interval.tick().await;
            maintenance.limiter.prune();
            if let Err(error) = db::purge_expired(&pool).await {
                tracing::warn!("cleanup failed: {error}");
            }
            if let Err(error) =
                workspace::services::attachment_service::purge_stale(&maintenance).await
            {
                tracing::warn!("attachment cleanup failed: {error}");
            }
            if let Err(error) = admin::session::purge(&maintenance).await {
                tracing::warn!("admin session cleanup failed: {error}");
            }
            let retention = maintenance
                .catalog
                .settings()
                .await
                .security_log_retention_days;
            if let Err(error) = events::purge_old(&pool, retention).await {
                tracing::warn!("security log cleanup failed: {error}");
            }
        }
    });

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .expect("bind port");
    tracing::info!("Solis server listening on port {port}");
    tracing::info!(
        "built-in AI instructions: {} characters",
        workspace::prompt::GLOBAL_INSTRUCTIONS
            .trim()
            .chars()
            .count()
    );
    axum::serve(listener, routes::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server");
}

async fn log_capabilities(config: &Config, catalog: &catalog::Catalog) {
    let flag = |enabled: bool| if enabled { "on" } else { "off" };
    let settings = catalog.settings().await;
    tracing::info!(
        "card/Apple Pay/Google Pay: {} · PayPal: {} · crypto: {} · email: {} · usage share: {:.0}% · default model: {} · admin panel: {}",
        flag(config.stripe.is_some()),
        flag(config.paypal.is_some()),
        flag(config.nowpayments.is_some()),
        flag(config.smtp.is_some()),
        settings.usage_share * 100.0,
        catalog.default_model().await.map(|model| model.id).unwrap_or_else(|| "none".into()),
        flag(!pages::ADMIN.assets.is_empty()),
    );
    for plan in catalog.plans().await.iter().filter(|plan| plan.enabled) {
        if config.stripe.is_some() && plan.stripe_price_id.is_none() {
            tracing::warn!(
                "plan {} has no Stripe price ID; card checkout for it is unavailable",
                plan.id
            );
        }
        if config.paypal.is_some() && plan.paypal_plan_id.is_none() {
            tracing::warn!(
                "plan {} has no PayPal plan ID; PayPal checkout for it is unavailable",
                plan.id
            );
        }
    }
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

async fn bootstrap_admin(pool: &sqlx::SqlitePool, config: &Config) {
    let Ok(email) = std::env::var("ADMIN_BOOTSTRAP_EMAIL") else {
        return;
    };
    let email = email.trim().to_string();
    if email.is_empty() {
        return;
    }
    let existing: i64 = match sqlx::query_scalar("SELECT COUNT(*) FROM admins")
        .fetch_one(pool)
        .await
    {
        Ok(count) => count,
        Err(error) => {
            tracing::error!("could not check for administrators: {error}");
            return;
        }
    };
    if existing > 0 {
        tracing::info!(
            "ADMIN_BOOTSTRAP_EMAIL is set but administrators already exist; remove the variable"
        );
        return;
    }
    let name = std::env::var("ADMIN_BOOTSTRAP_NAME")
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Administrator".to_string());
    match admin::system::insert_admin(pool, &email, &name, admin::rbac::Role::SuperAdmin).await {
        Ok((id, temporary)) => {
            if let Err(error) = admin::auth::cli_audit(
                pool,
                &config.auth_secret,
                "admin.create",
                &id,
                serde_json::json!({ "email": email, "role": "super_admin", "via": "bootstrap" }),
            )
            .await
            {
                tracing::error!("could not audit the first administrator: {error}");
            }
            tracing::warn!(
                "FIRST ADMIN CREATED for {email}. Temporary password: {temporary} . Sign in at {}/admin, then remove ADMIN_BOOTSTRAP_EMAIL from your variables.",
                config.public_url.trim_end_matches('/')
            );
        }
        Err(error) => tracing::error!("could not create the first administrator: {error}"),
    }
}
