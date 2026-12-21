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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceBuilder;
use tower_http::trace::TraceLayer;

async fn healthz() -> &'static str {
    "ok\n"
}

/// Router for a configured gateway with a real shutdown bridge. Every route
/// passes through the security header layer; Host/token gates live in the
/// handlers so they can be driven by a router test without a daemon.
pub type Connections = Arc<AtomicUsize>;

/// Shared counter of admitted WebSocket connections. Upgraded sockets are
/// detached from hyper's connection list, so graceful shutdown must wait on
/// this count to let their 1012 close frames flush before the process exits.
pub fn router_with_shutdown(state: GatewayState, shutdown: Shutdown) -> Router {
    router_with_connections(state, shutdown, Connections::default())
}

pub fn router_with_connections(
    state: GatewayState,
    shutdown: Shutdown,
    connections: Connections,
) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/auth", get(auth_probe))
        .merge(ws_gateway::ws_router())
        .fallback(get(entry_or_static))
        .layer(Extension(shutdown))
        .layer(Extension(connections))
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
    let state = GatewayState::new(None, None, resolve_public_dir());
    let connections = Connections::default();
    let router = router_with_connections(state, shutdown.clone(), Arc::clone(&connections));
    serve_with_state(listener, shutdown, router, connections).await
}

pub async fn serve_with_state(
    listener: TcpListener,
    shutdown: Shutdown,
    router: Router,
    connections: Connections,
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
        .await?;
        // Upgraded WebSockets are detached from hyper, so wait for their
        // shutdown drain (1012 close flushed, writer task done) before exit.
        while connections.load(Ordering::Acquire) > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    };
    shutdown::run_with_cap(shutdown, server, shutdown::FORCE_EXIT_AFTER).await
}
