//! Axum server for the gateway: the HTTP security perimeter from #1230 and the
//! live WebSocket route from #1235, both behind the shared auth/throttle gate.

use crate::http_handlers::{auth_probe, entry_or_static, security_headers_layer, GatewayState};
use crate::shutdown::{self, Shutdown};
use crate::static_serve::resolve_public_dir;
use crate::ws_gateway;
use axum::extract::Extension;
use axum::middleware::from_fn;
use axum::routing::get;
use axum::Router;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceBuilder;
use tower_http::trace::TraceLayer;

async fn healthz() -> &'static str {
    "ok\n"
}

/// Router for a configured gateway with a real shutdown bridge. Every route
/// passes through the security header layer; Host/token gates live in the
/// handlers so they can be driven by a router test without a daemon.
pub fn router_with_shutdown(state: GatewayState, shutdown: Shutdown) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/auth", get(auth_probe))
        .merge(ws_gateway::ws_router())
        .fallback(get(entry_or_static))
        .layer(Extension(shutdown))
        .layer(Extension(Arc::new(AtomicUsize::new(0))))
        .layer(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .layer(from_fn(security_headers_layer)),
        )
        .with_state(std::sync::Arc::new(state))
}

/// Router for tests and safe defaults where no operator signal exists.
pub fn router_with(state: GatewayState) -> Router {
    router_with_shutdown(state, Shutdown::never())
}

/// Auth-disabled router, used by the lifecycle test and as a safe default.
pub fn router() -> Router {
    router_with(GatewayState::new(None, None, resolve_public_dir()))
}

/// Serves until a signal arrives, then drains with a bounded force-exit cap.
pub async fn serve(listener: TcpListener, shutdown: Shutdown) -> Result<bool, io::Error> {
    serve_with_state(listener, shutdown, router()).await
}

pub async fn serve_with_state(
    listener: TcpListener,
    shutdown: Shutdown,
    router: Router,
) -> Result<bool, io::Error> {
    let mut axum_shutdown = shutdown.clone();
    let server = async move {
        // axum 0.8's WithGracefulShutdown implements IntoFuture, not Future.
        // ConnectInfo supplies the peer IP that keys the shared auth throttle.
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            if let Err(error) = axum_shutdown.wait_and_log().await {
                tracing::error!("[web] {error}");
            }
        })
        .await
    };
    shutdown::run_with_cap(shutdown, server, shutdown::FORCE_EXIT_AFTER).await
}
