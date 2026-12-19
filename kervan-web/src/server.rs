//! Minimal Axum server for the gateway skeleton.
//!
//! The health route is the live proof that the configured host/port is bound;
//! security gates, static files, and WebSockets are the next waves of #1241.

use crate::shutdown::{self, Shutdown};
use axum::{routing::get, Router};
use std::io;
use tokio::net::TcpListener;
use tower::ServiceBuilder;
use tower_http::trace::TraceLayer;

async fn healthz() -> &'static str {
    "ok\n"
}

pub fn router() -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .layer(ServiceBuilder::new().layer(TraceLayer::new_for_http()))
}

/// Serves until a signal arrives, then drains with a bounded force-exit cap.
pub async fn serve(listener: TcpListener, shutdown: Shutdown) -> Result<bool, io::Error> {
    let mut axum_shutdown = shutdown.clone();
    let server = async move {
        // axum 0.8's WithGracefulShutdown implements IntoFuture, not Future.
        axum::serve(listener, router())
            .with_graceful_shutdown(async move {
                if let Err(error) = axum_shutdown.wait_and_log().await {
                    tracing::error!("[web] {error}");
                }
            })
            .await
    };
    shutdown::run_with_cap(shutdown, server, shutdown::FORCE_EXIT_AFTER).await
}
