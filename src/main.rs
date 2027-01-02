#[cfg(unix)]
use std::future::pending;
use std::{
    env,
    io::{self, IsTerminal},
    panic,
    sync::Arc,
    time::Duration,
};

use axum::{Router, routing::get, serve};
use mimalloc::MiMalloc;
use sumi::{
    config::Config,
    logger::LogFormatter,
    renderer::CardRenderer,
    routes::{handle_metrics, handle_render_drop},
};
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal as unix_signal};
use tokio::{net::TcpListener, signal, time::timeout};
use tracing_subscriber::{
    filter::{LevelFilter, Targets},
    fmt,
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

// mimalloc avoids glibc malloc slowdowns when lots of threads allocate at once
// https://github.com/purpleprotocol/mimalloc_rust
// https://github.com/microsoft/mimalloc
// https://www.microsoft.com/en-us/research/wp-content/uploads/2019/06/mimalloc-tr-v1.pdf
#[global_allocator]
static ALLOC: MiMalloc = MiMalloc;

#[tokio::main]
async fn main() {
    const COLOR_SUMI: &str = "\x1b[38;2;255;180;162m";
    const RESET: &str = "\x1b[0m";
    const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

    setup_panic_hook();

    let default_filter =
        || Targets::new().with_default(LevelFilter::WARN).with_target("sumi", LevelFilter::INFO);
    let filter = env::var("RUST_LOG").map_or_else(
        |_| default_filter(),
        |raw| {
            raw.parse::<Targets>().unwrap_or_else(|e| {
                eprintln!("warn: invalid RUST_LOG '{raw}' ({e}), using default filter");
                default_filter()
            })
        },
    );

    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().event_format(LogFormatter))
        .init();

    let welcomer = include_str!("ascii.txt");
    let (color, reset) = if io::stdout().is_terminal() { (COLOR_SUMI, RESET) } else { ("", "") };
    println!();
    for line in welcomer.lines() {
        println!("{color}{line}{reset}");
    }

    let cfg = Config::from_env().unwrap_or_else(|e| {
        tracing::error!("failed to load config..\n      reason: {}", e);
        std::process::exit(1);
    });

    let renderer = match CardRenderer::new(&cfg.cards_dir) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("failed to wake sumi up..\n      reason: {}", e);
            std::process::exit(1);
        }
    };
    let state = Arc::new(renderer);

    let app = Router::new()
        .route("/health", get(|| async { "OK" }))
        .route("/metrics", get(handle_metrics))
        .route("/render/drop", get(handle_render_drop))
        .with_state(state.clone());

    let listener = match TcpListener::bind((cfg.host.as_str(), cfg.port)).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(
                "sumi failed to bind to {}:{}..\n      reason: {}",
                cfg.host,
                cfg.port,
                e
            );
            std::process::exit(1);
        }
    };

    if let Err(e) = serve(listener, app).with_graceful_shutdown(shutdown_signal()).await {
        tracing::error!("sumi's server crashed..\n      reason: {}", e);
        std::process::exit(1);
    }

    tracing::info!("sumi is going to sleep, finishing tasks..");
    if timeout(SHUTDOWN_TIMEOUT, state.wait_for_tasks_to_finish()).await.is_ok() {
        tracing::info!("sumi is sleeping.. zZz");
    } else {
        tracing::error!("sumi refused to sleep in time.. pulling the blanket anyway!");
    }
}

// routes panics through LogFormatter instead of Rust's default stderr dump
fn setup_panic_hook() {
    panic::set_hook(Box::new(|info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            s
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "sumi just crashed ..?"
        };

        if let Some(loc) = info.location() {
            tracing::error!(
                "sumi got sleepy..\n      reason: {}\n      location: {}:{}",
                msg,
                loc.file(),
                loc.line()
            );
        } else {
            tracing::error!("sumi got sleepy..\n      reason: {}", msg);
        }
    }));
}

/*
=============
shutdown_signal

https://github.com/tokio-rs/axum/blob/main/examples/graceful-shutdown/src/main.rs
https://tokio.rs/tokio/topics/shutdown
=============
*/
async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c().await.expect("sumi couldn't set up ctrl+c..");
    };

    #[cfg(unix)]
    tokio::select! {
        () = ctrl_c => {},
        () = wait_unix_signal(SignalKind::terminate()) => {},
        () = wait_unix_signal(SignalKind::quit()) => {},
    }

    #[cfg(not(unix))]
    ctrl_c.await;

    tracing::info!("sumi is yawning, time to take a nap..");
}

#[cfg(unix)]
async fn wait_unix_signal(kind: SignalKind) {
    match unix_signal(kind) {
        Ok(mut sig) => {
            sig.recv().await;
        }
        Err(e) => {
            tracing::error!("sumi couldn't hear the alarm..\n      reason: {e}");
            pending::<()>().await;
        }
    }
}
