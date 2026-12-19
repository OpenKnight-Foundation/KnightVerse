use actix_web::HttpResponse;
use once_cell::sync::{Lazy, OnceCell};
use prometheus::{
    CounterVec, Encoder, Gauge, GaugeVec, Histogram, HistogramOpts, Opts, Registry, TextEncoder,
};
use std::sync::Arc;

/// Global metrics registry
static REGISTRY: Lazy<Registry> = Lazy::new(|| Registry::new());

/// Global metrics instance
static GLOBAL_METRICS: OnceCell<Arc<Metrics>> = OnceCell::new();

/// Track if metrics have been registered to prevent duplicate registrations
static METRICS_REGISTERED: OnceCell<bool> = OnceCell::new();

/// Custom metrics for XLMate backend
pub struct Metrics {
    /// Number of currently active games
    pub active_games: Gauge,

    /// Number of active WebSocket connections
    pub ws_connections: Gauge,
    /// Open WebSocket connections by role: player | spectator
    pub ws_connections_by_role: GaugeVec,
    /// Inbound WS messages by fixed message type label
    pub ws_messages_received_total: CounterVec,
    /// Outbound WS messages by fixed message type label
    pub ws_messages_sent_total: CounterVec,
    /// Disconnects by reason: client | server | backpressure | error
    pub ws_disconnects_total: CounterVec,

    /// Database query duration in seconds
    pub db_query_duration: Histogram,

    /// Number of players in matchmaking queue
    pub matchmaking_queue_size: Gauge,

    /// Total AI requests (labeled by type: suggestion, analysis)
    pub ai_requests_total: CounterVec,

    /// Total authentication events (labeled by type and success status)
    pub auth_events_total: CounterVec,

    /// Total game events (labeled by type: created, completed, abandoned)
    pub game_events_total: CounterVec,

    /// Buffered outbound frames per spectator game room (labeled by game_id)
    pub spectator_queue_depth: GaugeVec,

    /// Spectator frames dropped due to outbound backpressure (labeled by game_id)
    pub spectator_frames_dropped_total: CounterVec,

    /// Spectator connections disconnected due to backpressure (labeled by game_id)
    pub spectator_backpressure_disconnects_total: CounterVec,
}

impl Metrics {
    /// Create a new Metrics instance with all metrics registered
    pub fn new() -> Self {
        let active_games = Gauge::new("xlmate_active_games", "Current number of active games")
            .expect("Failed to create active_games gauge");

        let ws_connections = Gauge::new(
            "xlmate_ws_connections",
            "Current number of active WebSocket connections",
        )
        .expect("Failed to create ws_connections gauge");

        let ws_connections_by_role = GaugeVec::new(
            Opts::new(
                "xlmate_ws_connections_by_role",
                "Open WebSocket connections labelled by role (player|spectator)",
            ),
            &["role"],
        )
        .expect("Failed to create ws_connections_by_role gauge");

        let ws_messages_received_total = CounterVec::new(
            Opts::new(
                "xlmate_ws_messages_received_total",
                "WebSocket messages received by message type",
            ),
            &["message_type"],
        )
        .expect("Failed to create ws_messages_received_total");

        let ws_messages_sent_total = CounterVec::new(
            Opts::new(
                "xlmate_ws_messages_sent_total",
                "WebSocket messages sent by message type",
            ),
            &["message_type"],
        )
        .expect("Failed to create ws_messages_sent_total");

        let ws_disconnects_total = CounterVec::new(
            Opts::new(
                "xlmate_ws_disconnects_total",
                "WebSocket disconnects by reason",
            ),
            &["reason"],
        )
        .expect("Failed to create ws_disconnects_total");

        let db_query_duration = Histogram::with_opts(
            HistogramOpts::new(
                "xlmate_db_query_duration_seconds",
                "Database query duration in seconds",
            )
            .buckets(vec![
                0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
            ]),
        )
        .expect("Failed to create db_query_duration histogram");

        let matchmaking_queue_size = Gauge::new(
            "xlmate_matchmaking_queue_size",
            "Number of players waiting in matchmaking queue",
        )
        .expect("Failed to create matchmaking_queue_size gauge");

        let ai_requests_total = CounterVec::new(
            Opts::new("xlmate_ai_requests_total", "Total number of AI requests"),
            &["request_type"],
        )
        .expect("Failed to create ai_requests_total counter");

        let auth_events_total = CounterVec::new(
            Opts::new(
                "xlmate_auth_events_total",
                "Total number of authentication events",
            ),
            &["event_type", "success"],
        )
        .expect("Failed to create auth_events_total counter");

        let game_events_total = CounterVec::new(
            Opts::new("xlmate_game_events_total", "Total number of game events"),
            &["event_type"],
        )
        .expect("Failed to create game_events_total counter");

        let spectator_queue_depth = GaugeVec::new(
            Opts::new(
                "xlmate_spectator_queue_depth",
                "Buffered outbound frames per spectator game room",
            ),
            &["game_id"],
        )
        .expect("Failed to create spectator_queue_depth gauge");

        let spectator_frames_dropped_total = CounterVec::new(
            Opts::new(
                "xlmate_spectator_frames_dropped_total",
                "Spectator frames dropped due to outbound backpressure",
            ),
            &["game_id"],
        )
        .expect("Failed to create spectator_frames_dropped_total counter");

        let spectator_backpressure_disconnects_total = CounterVec::new(
            Opts::new(
                "xlmate_spectator_backpressure_disconnects_total",
                "Spectator connections disconnected due to outbound backpressure",
            ),
            &["game_id"],
        )
        .expect("Failed to create spectator_backpressure_disconnects_total counter");

        // Register all metrics (only once)
        METRICS_REGISTERED.get_or_init(|| {
            REGISTRY
                .register(Box::new(active_games.clone()))
                .expect("Failed to register active_games");
            REGISTRY
                .register(Box::new(ws_connections.clone()))
                .expect("Failed to register ws_connections");
            REGISTRY
                .register(Box::new(ws_connections_by_role.clone()))
                .expect("Failed to register ws_connections_by_role");
            REGISTRY
                .register(Box::new(ws_messages_received_total.clone()))
                .expect("Failed to register ws_messages_received_total");
            REGISTRY
                .register(Box::new(ws_messages_sent_total.clone()))
                .expect("Failed to register ws_messages_sent_total");
            REGISTRY
                .register(Box::new(ws_disconnects_total.clone()))
                .expect("Failed to register ws_disconnects_total");
            REGISTRY
                .register(Box::new(db_query_duration.clone()))
                .expect("Failed to register db_query_duration");
            REGISTRY
                .register(Box::new(matchmaking_queue_size.clone()))
                .expect("Failed to register matchmaking_queue_size");
            REGISTRY
                .register(Box::new(ai_requests_total.clone()))
                .expect("Failed to register ai_requests_total");
            REGISTRY
                .register(Box::new(auth_events_total.clone()))
                .expect("Failed to register auth_events_total");
            REGISTRY
                .register(Box::new(game_events_total.clone()))
                .expect("Failed to register game_events_total");
            REGISTRY
                .register(Box::new(spectator_queue_depth.clone()))
                .expect("Failed to register spectator_queue_depth");
            REGISTRY
                .register(Box::new(spectator_frames_dropped_total.clone()))
                .expect("Failed to register spectator_frames_dropped_total");
            REGISTRY
                .register(Box::new(spectator_backpressure_disconnects_total.clone()))
                .expect("Failed to register spectator_backpressure_disconnects_total");
            true
        });

        Metrics {
            active_games,
            ws_connections,
            ws_connections_by_role,
            ws_messages_received_total,
            ws_messages_sent_total,
            ws_disconnects_total,
            db_query_duration,
            matchmaking_queue_size,
            ai_requests_total,
            auth_events_total,
            game_events_total,
            spectator_queue_depth,
            spectator_frames_dropped_total,
            spectator_backpressure_disconnects_total,
        }
    }

    /// Get the global registry
    pub fn registry() -> &'static Registry {
        &REGISTRY
    }
}

/// Initialize metrics and return shared instance (idempotent)
pub fn init_metrics() -> Arc<Metrics> {
    GLOBAL_METRICS
        .get_or_init(|| Arc::new(Metrics::new()))
        .clone()
}

/// Get global metrics instance
fn get_global_metrics() -> Option<&'static Arc<Metrics>> {
    GLOBAL_METRICS.get()
}

/// Increment active games counter
pub fn increment_active_games() {
    if let Some(metrics) = get_global_metrics() {
        metrics.active_games.inc();
    }
}

/// Decrement active games counter
pub fn decrement_active_games() {
    if let Some(metrics) = get_global_metrics() {
        metrics.active_games.dec();
    }
}

/// Increment WebSocket connections counter
pub fn increment_ws_connections() {
    if let Some(metrics) = get_global_metrics() {
        metrics.ws_connections.inc();
    }
}

/// Decrement WebSocket connections counter
pub fn decrement_ws_connections() {
    if let Some(metrics) = get_global_metrics() {
        metrics.ws_connections.dec();
    }
}

/// Set WebSocket connections to specific value
pub fn set_ws_connections(count: i64) {
    if let Some(metrics) = get_global_metrics() {
        metrics.ws_connections.set(count as f64);
    }
}

/// Observe database query duration
pub fn observe_db_query_duration(duration: f64) {
    if let Some(metrics) = get_global_metrics() {
        metrics.db_query_duration.observe(duration);
    }
}

/// Set matchmaking queue size
pub fn set_matchmaking_queue_size(size: i64) {
    if let Some(metrics) = get_global_metrics() {
        metrics.matchmaking_queue_size.set(size as f64);
    }
}

/// Increment matchmaking queue size
pub fn increment_matchmaking_queue() {
    if let Some(metrics) = get_global_metrics() {
        metrics.matchmaking_queue_size.inc();
    }
}

/// Decrement matchmaking queue size
pub fn decrement_matchmaking_queue() {
    if let Some(metrics) = get_global_metrics() {
        metrics.matchmaking_queue_size.dec();
    }
}

/// Increment AI requests counter
pub fn increment_ai_requests(request_type: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .ai_requests_total
            .with_label_values(&[request_type])
            .inc();
    }
}

/// Increment authentication events counter
pub fn increment_auth_events(event_type: &str, success: bool) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .auth_events_total
            .with_label_values(&[event_type, if success { "true" } else { "false" }])
            .inc();
    }
}

/// Increment game events counter
pub fn increment_game_events(event_type: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .game_events_total
            .with_label_values(&[event_type])
            .inc();
    }
}

/// Set the current outbound queue depth for a spectator game room.
pub fn set_spectator_queue_depth(game_id: &str, depth: usize) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .spectator_queue_depth
            .with_label_values(&[game_id])
            .set(depth as f64);
    }
}

/// Record frames dropped from a spectator's outbound queue.
pub fn increment_spectator_frames_dropped(game_id: &str, dropped: u64) {
    if dropped > 0 {
        if let Some(metrics) = get_global_metrics() {
            metrics
                .spectator_frames_dropped_total
                .with_label_values(&[game_id])
                .inc_by(dropped as f64);
        }
    }
}

/// Record a spectator disconnect caused by sustained outbound backpressure.
pub fn increment_spectator_backpressure_disconnects(game_id: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .spectator_backpressure_disconnects_total
            .with_label_values(&[game_id])
            .inc();
    }
}

/// Metrics endpoint handler - returns Prometheus-formatted metrics
pub async fn metrics_handler() -> HttpResponse {
    let encoder = TextEncoder::new();
    let metric_families = REGISTRY.gather();
    let mut buffer = Vec::new();

    match encoder.encode(&metric_families, &mut buffer) {
        Ok(_) => HttpResponse::Ok()
            .content_type("text/plain; version=0.0.4; charset=utf-8")
            .body(buffer),
        Err(e) => {
            HttpResponse::InternalServerError().body(format!("Failed to encode metrics: {}", e))
        }
    }
}

pub fn increment_ws_connection_role(role: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics.ws_connections.inc();
        metrics
            .ws_connections_by_role
            .with_label_values(&[role])
            .inc();
    }
}

pub fn decrement_ws_connection_role(role: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics.ws_connections.dec();
        metrics
            .ws_connections_by_role
            .with_label_values(&[role])
            .dec();
    }
}

pub fn inc_ws_message_received(message_type: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .ws_messages_received_total
            .with_label_values(&[message_type])
            .inc();
    }
}

pub fn inc_ws_message_sent(message_type: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .ws_messages_sent_total
            .with_label_values(&[message_type])
            .inc();
    }
}

pub fn inc_ws_disconnect(reason: &str) {
    if let Some(metrics) = get_global_metrics() {
        metrics
            .ws_disconnects_total
            .with_label_values(&[reason])
            .inc();
    }
}
