use crate::AppState;
use axum::{
    extract::{MatchedPath, Request, State},
    middleware::Next,
    response::Response,
};
use std::time::Instant;
use tracing::info;

pub async fn latency_tracker(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let start = Instant::now();
    // Prefer the matched route template (`/api/v1/chains/{chain}`) so that
    // parameterised paths do not blow up log cardinality; requests that match no
    // route fall back to the raw path.
    let path = req
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());
    let method = req.method().to_string();

    let response = next.run(req).await;

    let latency = start.elapsed().as_millis() as u64;
    info!(
        method = %method,
        path = %path,
        status = %response.status(),
        latency_ms = %latency,
        "API Request processed"
    );

    // Lock-free: the counters are atomics, so counting never serialises the
    // request path against handlers holding the state lock.
    state.counters.record_request(&path);

    response
}
