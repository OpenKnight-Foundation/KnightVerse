use actix::prelude::*;
use actix_web::error::{ErrorInternalServerError, ErrorUnauthorized};
use actix_web::{web, Error, HttpRequest, HttpResponse};
use actix_web_actors::ws;
use db::DbPool;
use dto::games::GameDisplayDTO;
use error::error::ApiError;
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use security::jwt::{Claims, TokenType};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::env;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::redis_broadcast::{spawn_subscriber_task, RedisBroadcaster};
use crate::moderation::{self, ChatDecision, ChatModerator};
use crate::move_order::{MoveDecision, MoveOrderGuard};
use crate::redis_broadcast::{spawn_subscriber_task, RedisBroadcaster, SpectatorSubscription};
use crate::redis_broadcast::{spawn_subscriber_task, RedisBroadcaster};

use chrono::{DateTime, Utc};
use tokio::task::JoinHandle;

/// Player connection status
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ConnectionStatus {
    Connected,
    Reconnecting,
    Disconnected,
}

/// Player state within a game session
#[derive(Debug)]
pub struct PlayerConnectionState {
    pub player_id: Uuid,
    pub status: ConnectionStatus,
    pub disconnected_at: Option<DateTime<Utc>>,
    pub grace_timer: Option<JoinHandle<()>>,
    pub addr: Option<Recipient<WsMessage>>,
}

/// Game session state tracking all players in a game
#[derive(Debug)]
pub struct GameSessionState {
    pub game_id: String,
    pub players: HashMap<Uuid, PlayerConnectionState>,
    pub is_active: bool,
}

/// Connection state tracker actor that manages all active game sessions
pub struct ConnectionStateTracker {
    game_sessions: HashMap<String, GameSessionState>,
    db_pool: Option<DbPool>,
}

/// Message to mark a player as disconnected (start grace period)
#[derive(Message)]
#[rtype(result = "()")]
pub struct PlayerDisconnected {
    pub game_id: String,
    pub player_id: Uuid,
}

/// Message to mark a player as reconnected
#[derive(Message)]
#[rtype(result = "()")]
pub struct PlayerReconnected {
    pub game_id: String,
    pub player_id: Uuid,
    pub addr: Recipient<WsMessage>,
}

/// Message sent when grace period expires
#[derive(Message)]
#[rtype(result = "()")]
pub struct GracePeriodExpired {
    pub game_id: String,
    pub player_id: Uuid,
}

/// Message to get full game state for syncing on reconnect
#[derive(Message)]
#[rtype(result = "Result<GameDisplayDTO, ApiError>")]
pub struct GetGameState {
    pub game_id: String,
}

/// Introspection message for a single player's tracked connection state.
/// Used by tests to observe `ConnectionStateTracker`'s internal state without
/// reaching into the actor directly (actix actors don't expose that).
#[derive(Message)]
#[rtype(result = "Option<PlayerStatusSnapshot>")]
pub struct GetPlayerStatus {
    pub game_id: String,
    pub player_id: Uuid,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerStatusSnapshot {
    pub status: ConnectionStatus,
    pub has_grace_timer: bool,
    pub session_is_active: bool,
}

/// OpponentDisconnected message sent to connected opponent with grace seconds left
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct OpponentDisconnectedPayload {
    pub grace_seconds_left: u32,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(tag = "type", content = "payload")]
pub enum ExtendedWsMessage {
    Original(WsMessage),
    OpponentDisconnected(OpponentDisconnectedPayload),
    OpponentReconnected,
}

/// Server wall-clock in milliseconds, used as `now_ms` for the reorder window.
fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// Core WebSocket message types
#[derive(Message, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[rtype(result = "()")]
#[serde(tag = "type", content = "payload")]
pub enum WsMessage {
    Move {
        from: String,
        to: String,
        san: String,
        fen: String,
        /// Client-side monotonically increasing sequence id (BE-135).
        ///
        /// `#[serde(default)]` keeps this backward compatible: a client that
        /// does not stamp its moves deserializes to `None` and its moves are
        /// forwarded in arrival order, exactly as before.
        #[serde(default)]
        seq: Option<u64>,
    },
    Clock {
        white: u32,
        black: u32,
    },
    End {
        result: String,
        final_fen: String,
    },
    /// BE-151: a player resigning is a distinct action; the server settles the
    /// game and emits `End` itself.
    Resign,
    Error {
        code: u16,
        message: String,
    },
    ReconnectToken {
        token: String,
        expires_in: u32,
    },
    /// Engine evaluation update, published to spectators only.
    Eval {
        score_cp: i32,
        depth: u16,
        best_line: Vec<String>,
    },
    /// Spectator chat. Published/consumed entirely via Redis fan-out; never
    /// routed through the core game actor loop.
    Chat {
        user: String,
        message: String,
    },
    /// Current spectator count for a game. Throttled/batched on the
    /// subscriber side so bursts of joins/leaves don't flood clients.
    SpectatorCount {
        count: u32,
    },
    OpponentDisconnected(OpponentDisconnectedPayload),
    OpponentReconnected,
    FullStateSync {
        fen: String,
        move_list: Vec<String>,
        white_time: u32,
        black_time: u32,
    },
}

/// Actor messages (used by the in-process lobby, i.e. the player fast path)
#[derive(Message)]
#[rtype(result = "()")]
pub struct Connect {
    pub game_id: String,
    pub addr: Recipient<WsMessage>,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Disconnect {
    pub game_id: String,
    pub addr: Recipient<WsMessage>,
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Broadcast {
    pub game_id: String,
    pub message: WsMessage,
}

/// Internal control message sent by the spectator fan-out pump when a
/// connection's bounded outbound queue stayed saturated, so the connection
/// must be dropped rather than buffered indefinitely.
#[derive(Message)]
#[rtype(result = "()")]
pub struct SpectatorDisconnect {
    pub game_id: String,
}

/// Lobby state actor.
///
/// IMPORTANT: this now only holds *player* connections (at most two per
/// game, plus any same-node infra that legitimately needs the low-latency
/// path). Spectators are intentionally never registered here — see the
/// module doc in `redis_broadcast.rs` for why. This keeps `Broadcast`'s
/// fan-out cost bounded by player count instead of by (potentially
/// thousands of) spectators, which is what caused the CPU bottleneck this
/// change addresses.
pub struct LobbyState {
    sessions: HashMap<String, HashSet<Recipient<WsMessage>>>,
}

impl Default for LobbyState {
    fn default() -> Self {
        Self::new()
    }
}

impl LobbyState {
    pub fn new() -> Self {
        LobbyState {
            sessions: HashMap::new(),
        }
    }
}

impl Actor for LobbyState {
    type Context = Context<Self>;
}

impl Handler<Connect> for LobbyState {
    type Result = ();

    fn handle(&mut self, msg: Connect, _: &mut Context<Self>) {
        let entry = self.sessions.entry(msg.game_id).or_default();
        entry.insert(msg.addr);
    }
}

impl Handler<Disconnect> for LobbyState {
    type Result = ();

    fn handle(&mut self, msg: Disconnect, _: &mut Context<Self>) {
        if let Some(set) = self.sessions.get_mut(&msg.game_id) {
            set.remove(&msg.addr);
            if set.is_empty() {
                self.sessions.remove(&msg.game_id);
            }
        }
    }
}

impl Handler<Broadcast> for LobbyState {
    type Result = ();

    fn handle(&mut self, msg: Broadcast, _: &mut Context<Self>) {
        if let Some(set) = self.sessions.get(&msg.game_id) {
            for recipient in set.iter() {
                // backpressure: drop if send fails
                recipient.do_send(msg.message.clone());
            }
        }
    }
}

impl Default for ConnectionStateTracker {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ConnectionStateTracker {
    const GRACE_PERIOD_SECONDS: u64 = 60;

    pub fn new(db_pool: Option<DbPool>) -> Self {
        ConnectionStateTracker {
            game_sessions: HashMap::new(),
            db_pool,
        }
    }

    /// Get or create a game session
    fn get_or_create_session(&mut self, game_id: String) -> &mut GameSessionState {
        self.game_sessions
            .entry(game_id.clone())
            .or_insert_with(|| GameSessionState {
                game_id,
                players: HashMap::new(),
                is_active: true,
            })
    }

    /// Broadcast message to all other players in the game
    fn broadcast_to_other_players(
        session: &GameSessionState,
        exclude_player_id: Uuid,
        message: WsMessage,
    ) {
        for (player_id, player_state) in &session.players {
            if *player_id != exclude_player_id {
                if let Some(addr) = &player_state.addr {
                    let _ = addr.do_send(message.clone());
                }
            }
        }
    }
}

impl Actor for ConnectionStateTracker {
    type Context = Context<Self>;
}

/// Handle PlayerDisconnected message - start grace period timer
impl Handler<PlayerDisconnected> for ConnectionStateTracker {
    type Result = ();

    fn handle(&mut self, msg: PlayerDisconnected, ctx: &mut Context<Self>) {
        let session = self.get_or_create_session(msg.game_id.clone());

        if !session.is_active {
            return;
        }

        let should_start_grace_period = match session.players.get_mut(&msg.player_id) {
            Some(player_state) if player_state.status != ConnectionStatus::Disconnected => {
                player_state.status = ConnectionStatus::Reconnecting;
                player_state.disconnected_at = Some(Utc::now());
                player_state.addr = None;
                true
            }
            _ => false,
        };

        if !should_start_grace_period {
            return;
        }

        info!(
            "Player {} disconnected from game {}, starting {}s grace period",
            msg.player_id,
            msg.game_id,
            Self::GRACE_PERIOD_SECONDS
        );

        Self::broadcast_to_other_players(
            session,
            msg.player_id,
            WsMessage::OpponentDisconnected(OpponentDisconnectedPayload {
                grace_seconds_left: Self::GRACE_PERIOD_SECONDS as u32,
            }),
        );

        let tracker_addr = ctx.address().clone();
        let game_id_clone = msg.game_id.clone();
        let player_id_clone = msg.player_id;
        let timer_handle = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(Self::GRACE_PERIOD_SECONDS)).await;
            tracker_addr.do_send(GracePeriodExpired {
                game_id: game_id_clone,
                player_id: player_id_clone,
            });
        });

        if let Some(player_state) = session.players.get_mut(&msg.player_id) {
            player_state.grace_timer = Some(timer_handle);
        }
    }
}

/// Handle PlayerReconnected message - cancel timer, sync state
impl Handler<PlayerReconnected> for ConnectionStateTracker {
    type Result = ();

    fn handle(&mut self, msg: PlayerReconnected, _ctx: &mut Context<Self>) {
        let session = self.get_or_create_session(msg.game_id.clone());

        if !session.is_active {
            return;
        }

        if let Some(player_state) = session.players.get_mut(&msg.player_id) {
            if let Some(timer) = player_state.grace_timer.take() {
                timer.abort();
                info!(
                    "Player {} reconnected to game {}, grace period cancelled",
                    msg.player_id, msg.game_id
                );
            }

            player_state.status = ConnectionStatus::Connected;
            player_state.disconnected_at = None;
            player_state.addr = Some(msg.addr.clone());

            Self::broadcast_to_other_players(
                session,
                msg.player_id,
                WsMessage::OpponentReconnected,
            );

            if let Some(db_pool) = &self.db_pool {
                let db_pool_clone = db_pool.clone();
                let addr_clone = msg.addr.clone();
                let game_id_uuid = match Uuid::parse_str(&msg.game_id) {
                    Ok(id) => id,
                    Err(_) => return,
                };

                tokio::spawn(async move {
                    match service::games::GameService::get_game(&db_pool_clone, game_id_uuid).await
                    {
                        Ok(game_state) => {
                            let move_list: Vec<String> = game_state
                                .move_history
                                .into_iter()
                                .map(|m| m.to_string())
                                .collect();

                            let sync_message = WsMessage::FullStateSync {
                                fen: game_state.current_fen,
                                move_list,
                                white_time: game_state.white_time_remaining as u32,
                                black_time: game_state.black_time_remaining as u32,
                            };

                            let _ = addr_clone.do_send(sync_message);
                            info!(
                                "Sent full state sync to reconnected player {} in game {}",
                                msg.player_id, msg.game_id
                            );
                        }
                        Err(e) => {
                            error!("Failed to fetch game state for sync: {}", e);
                        }
                    }
                });
            }
        } else {
            session.players.insert(
                msg.player_id,
                PlayerConnectionState {
                    player_id: msg.player_id,
                    status: ConnectionStatus::Connected,
                    disconnected_at: None,
                    grace_timer: None,
                    addr: Some(msg.addr),
                },
            );
            info!("New player {} added to game {}", msg.player_id, msg.game_id);
        }
    }
}

/// Handle GracePeriodExpired message - trigger abandonment timeout
impl Handler<GracePeriodExpired> for ConnectionStateTracker {
    type Result = ();

    fn handle(&mut self, msg: GracePeriodExpired, _: &mut Context<Self>) {
        let session = match self.game_sessions.get_mut(&msg.game_id) {
            Some(s) => s,
            None => return,
        };

        if !session.is_active {
            return;
        }

        if let Some(player_state) = session.players.get_mut(&msg.player_id) {
            if player_state.status == ConnectionStatus::Reconnecting {
                info!(
                    "Grace period expired for player {} in game {}, triggering abandonment",
                    msg.player_id, msg.game_id
                );

                player_state.status = ConnectionStatus::Disconnected;
                player_state.grace_timer = None;
                session.is_active = false;

                if let Some(db_pool) = &self.db_pool {
                    let db_pool_clone = db_pool.clone();
                    let game_id_uuid = match Uuid::parse_str(&msg.game_id) {
                        Ok(id) => id,
                        Err(_) => return,
                    };
                    let player_id_clone = msg.player_id;

                    tokio::spawn(async move {
                        match service::games::GameService::abandon_game(
                            &db_pool_clone,
                            game_id_uuid,
                            player_id_clone,
                        )
                        .await
                        {
                            Ok(_) => {
                                info!(
                                    "Successfully marked game {} as abandoned by player {}",
                                    game_id_uuid, player_id_clone
                                );
                            }
                            Err(e) => {
                                error!("Failed to mark game as abandoned: {}", e);
                            }
                        }
                    });
                }
            }
        }
    }
}

/// Handle GetPlayerStatus — introspection for tests.
impl Handler<GetPlayerStatus> for ConnectionStateTracker {
    type Result = Option<PlayerStatusSnapshot>;

    fn handle(&mut self, msg: GetPlayerStatus, _: &mut Context<Self>) -> Self::Result {
        let session = self.game_sessions.get(&msg.game_id)?;
        let player_state = session.players.get(&msg.player_id)?;
        Some(PlayerStatusSnapshot {
            status: player_state.status.clone(),
            has_grace_timer: player_state.grace_timer.is_some(),
            session_is_active: session.is_active,
        })
    }
}

/// WebSocket session actor. Handles both players and spectators; behavior
/// diverges based on `is_spectator`.
pub struct WsSession {
    pub game_id: String,
    pub lobby: Addr<LobbyState>,
    pub connection_tracker: Addr<ConnectionStateTracker>,
    pub redis: RedisBroadcaster,
    /// Chat moderation: local word filter plus the process-wide mute ledger.
    pub moderator: ChatModerator,
    pub hb: std::time::Instant,
    pub user_id: i32,
    pub player_id: Uuid,
    pub username: String,
    pub session_id: String,
    pub is_spectator: bool,
    pub redis_sub_task: Option<JoinHandle<()>>,
    pub redis_sub_task: Option<SpectatorSubscription>,
<<<<<<< HEAD
    pub redis_sub_task: Option<JoinHandle<()>>,
=======
    /// Out-of-order move resolution for this player (BE-135).
    pub move_order: MoveOrderGuard,
    /// BE-148/149: server-side persistence and clock authority.
    pub db_pool: Option<DbPool>,
    pub white_time_ms: u64,
    pub black_time_ms: u64,
    pub last_move_ms: u64,
    pub clocks_initialized: bool,
    /// BE-201: per-connection client frame token bucket.
    pub session_limiter: crate::rate_limiter::SessionRateLimiter,
>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
}

impl WsSession {
    /// Server sends a ping every 15 seconds to detect dead connections
    const HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
    /// Terminate connection if no pong received within 25 seconds (15s interval + 10s grace)
    const CLIENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);

    /// Generate a reconnection token for this session
    fn generate_reconnect_token(&self) -> Result<String, jsonwebtoken::errors::Error> {
        let secret =
            env::var("JWT_SECRET_KEY").unwrap_or_else(|_| "development_secret_key".to_string());
        let jwt_service = security::jwt::JwtService::new(secret, 3600);
        jwt_service.generate_reconnect_token(
            self.user_id,
            &self.username,
            self.player_id,
            &self.session_id,
        )
    }

    fn hb(&self, ctx: &mut ws::WebsocketContext<Self>) {
        ctx.run_interval(Self::HEARTBEAT_INTERVAL, |act, ctx| {
            let elapsed = std::time::Instant::now().duration_since(act.hb);
            if elapsed > Self::CLIENT_TIMEOUT {
                warn!(
                    "WebSocket timeout for game {}: no pong in {}s, terminating connection",
                    act.game_id,
                    elapsed.as_secs()
                );
                ctx.stop();
                return;
            }
            ctx.ping(b"");
        });
    }
}

impl Actor for WsSession {
    type Context = ws::WebsocketContext<Self>;

    fn started(&mut self, ctx: &mut Self::Context) {
        self.hb(ctx);


        let addr = ctx.address().recipient();
        if self.is_spectator {
            let recipient = ctx.address().recipient();
            let handle = spawn_subscriber_task(self.redis.clone(), self.game_id.clone(), recipient);
        let addr: Recipient<WsMessage> = ctx.address().recipient();
        if self.is_spectator {
            let recipient: Recipient<WsMessage> = ctx.address().recipient();
            let disconnect: Recipient<SpectatorDisconnect> = ctx.address().recipient();
            let handle = spawn_subscriber_task(
                self.redis.clone(),
                self.game_id.clone(),
                recipient,
                disconnect,
            );
            self.redis_sub_task = Some(handle);

            let redis = self.redis.clone();
            let game_id = self.game_id.clone();
            actix::spawn(async move {
                redis.spectator_joined(&game_id).await;
            });
        } else {
            self.lobby.do_send(Connect {
                game_id: self.game_id.clone(),
                addr: addr.clone(),
            });
            self.connection_tracker.do_send(PlayerReconnected {
                game_id: self.game_id.clone(),
                player_id: self.player_id,
                addr,
            });
        }
    }

    fn stopped(&mut self, ctx: &mut Self::Context) {
        info!(
            "WebSocket disconnected for game: {} (spectator={})",
            self.game_id, self.is_spectator
        );

        if self.is_spectator {
            if let Some(handle) = self.redis_sub_task.take() {
                handle.abort();
            }
            let redis = self.redis.clone();
            let game_id = self.game_id.clone();
            actix::spawn(async move {
                redis.spectator_left(&game_id).await;
            });
            // Spectators don't get reconnect tokens today: reconnection
            // re-subscribes fresh and re-syncs from current game state
            // rather than replaying a session.
            return;
        }

        if let Ok(reconnect_token) = self.generate_reconnect_token() {
            let reconnect_msg = WsMessage::ReconnectToken {
                token: reconnect_token,
                expires_in: 60,
            };
            if let Err(e) = ctx.address().try_send(reconnect_msg) {
                warn!(
                    "Could not send reconnection token (connection already closed): {}",
                    e
                );
            }
            info!("Sent reconnection token for user: {}", self.username);
        } else {
            error!(
                "Failed to generate reconnection token for user: {}",
                self.username
            );
        }

        let addr = ctx.address().recipient();
        self.lobby.do_send(Disconnect {
            game_id: self.game_id.clone(),
            addr,
        });

        self.connection_tracker.do_send(PlayerDisconnected {
            game_id: self.game_id.clone(),
            player_id: self.player_id,
        });

        if let Some(handle) = self.redis_sub_task.take() {
            handle.abort();
        }
    }
}

impl StreamHandler<Result<ws::Message, ws::ProtocolError>> for WsSession {
    fn handle(&mut self, msg: Result<ws::Message, ws::ProtocolError>, ctx: &mut Self::Context) {
        match msg {
            Ok(ws::Message::Ping(msg)) => {
                self.hb = std::time::Instant::now();
                ctx.pong(&msg);
            }
            Ok(ws::Message::Pong(_)) => {
                self.hb = std::time::Instant::now();
            }
            Ok(ws::Message::Text(text)) => {
                // BE-201: enforce per-connection client frame budget.
                // Heartbeat pongs are excluded (they are ws::Message::Pong, not Text).
                use crate::rate_limiter::{FrameDecision, DropReason};
                match self.session_limiter.check(std::time::Instant::now()) {
                    FrameDecision::Accept => {}
                    FrameDecision::Dropped(DropReason::RateExceeded) => {
                        let _ = ctx.address().try_send(WsMessage::Error {
                            code: 429,
                            message: "Message rate limit exceeded".to_string(),
                        });
                        return;
                    }
                    FrameDecision::InCooldown { retry_after_secs } => {
                        let _ = ctx.address().try_send(WsMessage::Error {
                            code: 429,
                            message: format!(
                                "Connection throttled. Retry after {}s",
                                retry_after_secs
                            ),
                        });
                        ctx.close(Some(ws::CloseReason {
                            code: ws::CloseCode::Policy,
                            description: Some("message rate limit exceeded".to_string()),
                        }));
                        ctx.stop();
                        return;
                    }
                    FrameDecision::Dropped(_) => return,
                }

                let Ok(ws_msg) = serde_json::from_str::<WsMessage>(&text) else {
                    return;
                };

                if self.is_spectator {
                    self.handle_spectator_message(ws_msg, ctx);
                } else {
                    self.handle_player_message(ws_msg, ctx);
                }
            }
            Ok(ws::Message::Binary(_)) => {}
            Ok(ws::Message::Close(reason)) => {
                ctx.close(reason);
                ctx.stop();
            }
            _ => {}
        }
    }
}

impl WsSession {
    /// Player-originated message handling. Moves are validated and persisted
    /// through `GameService` before anything is broadcast (BE-148); clocks and
    /// end results are never trusted from clients (BE-149/BE-150).
    fn handle_player_message(&mut self, ws_msg: WsMessage, ctx: &mut ws::WebsocketContext<Self>) {
        match ws_msg {
            WsMessage::Move { from, to, san, fen, seq } => {
                // BE-135: sequenced moves go through the reorder buffer first.
                let now_ms = now_millis();
                let player_key = self.player_id.to_string();
                match self.move_order.accept(&player_key, seq, &san, now_ms) {
                    MoveDecision::Apply(_) => {}
                    MoveDecision::Buffered { .. } => {
                        debug!(
                            "Move seq {:?} from {} held in reorder buffer ({} pending)",
                            seq,
                            self.username,
                            self.move_order.buffered(&player_key)
                        );
                        return;
                    }
                    MoveDecision::Duplicate => {
                        debug!("Duplicate move seq {:?} from {} dropped", seq, self.username);
                        return;
                    }
                    MoveDecision::Retransmit(missing) => {
                        warn!(
                            "Moves {:?} missing from {} after reorder window",
                            missing,
                            self.username
                        );
                        return;
                    }
                }

                let Some(db_pool) = self.db_pool.clone() else {
                    self.reject_move(ctx, "Move persistence unavailable".to_string());
                    return;
                };
                let Ok(game_id) = Uuid::parse_str(&self.game_id) else {
                    self.reject_move(ctx, "Invalid game id".to_string());
                    return;
                };
                let player_id = self.player_id;
                let username = self.username.clone();
                let redis = self.redis.clone();
                let game_id_str = self.game_id.clone();
                let recipient: Recipient<WsMessage> = ctx.address().recipient();
                let uci = format!("{from}{to}");
                let move_at_ms = now_ms;

                let fut = async move {
                    service::games::GameService::make_move(
                        &db_pool,
                        game_id,
                        player_id,
                        dto::games::MakeMoveRequest { chess_move: uci },
                    )
                    .await
                };
                let actor_fut = actix::fut::wrap_future(fut).map(
                    move |result, act: &mut WsSession, ctx| match result {
                        Ok(game) => {
                            // BE-149: derive clocks on the server from move
                            // timestamps; client Clock frames are never used.
                            if !act.clocks_initialized {
                                let initial = game.time_control.max(0) as u64 * 1000;
                                act.white_time_ms = initial;
                                act.black_time_ms = initial;
                                act.last_move_ms = move_at_ms;
                                act.clocks_initialized = true;
                            } else {
                                let elapsed = move_at_ms.saturating_sub(act.last_move_ms);
                                if game.white_player_id == player_id {
                                    act.white_time_ms = act.white_time_ms.saturating_sub(elapsed);
                                } else {
                                    act.black_time_ms = act.black_time_ms.saturating_sub(elapsed);
                                }
                                act.last_move_ms = move_at_ms;
                            }

                            let authoritative = WsMessage::Move {
                                from: from.clone(),
                                to: to.clone(),
                                san: san.clone(),
                                fen: game.current_fen.clone(),
                                seq,
                            };
                            act.lobby.do_send(Broadcast {
                                game_id: game_id_str.clone(),
                                message: authoritative.clone(),
                            });
                            act.redis
                                .publish_fire_and_forget(&game_id_str, &authoritative);

                            let clock = WsMessage::Clock {
                                white: (act.white_time_ms / 1000) as u32,
                                black: (act.black_time_ms / 1000) as u32,
                            };
                            act.redis.publish_fire_and_forget(&game_id_str, &clock);
                            let _ = ctx.address().try_send(clock);

                            if !matches!(game.result, dto::games::GameResult::InProgress) {
                                act.redis.publish_fire_and_forget(
                                    &game_id_str,
                                    &WsMessage::End {
                                        result: format!("{:?}", game.result),
                                        final_fen: game.current_fen.clone(),
                                    },
                                );
                            }
                        }
                        Err(e) => {
                            warn!("Rejected WS move from {}: {}", username, e);
                            let _ = recipient.do_send(WsMessage::Error {
                                code: 400,
                                message: format!("Illegal move: {e}"),
                            });
                        }
                    },
                );
                ctx.spawn(actor_fut);
            }
            WsMessage::Resign => {
                let Some(db_pool) = self.db_pool.clone() else {
                    self.reject_move(ctx, "Move persistence unavailable".to_string());
                    return;
                };
                let Ok(game_id) = Uuid::parse_str(&self.game_id) else {
                    return;
                };
                let player_id = self.player_id;
                let redis = self.redis.clone();
                let game_id_str = self.game_id.clone();
                let fut = async move {
                    service::games::GameService::abandon_game(&db_pool, game_id, player_id).await
                };
                let actor_fut = actix::fut::wrap_future(fut).map(
                    move |result, _act: &mut WsSession, _ctx| match result {
                        Ok(game) => {
                            redis.publish_fire_and_forget(
                                &game_id_str,
                                &WsMessage::End {
                                    result: "resignation".to_string(),
                                    final_fen: game.current_fen,
                                },
                            );
                        }
                        Err(e) => warn!("Failed to resign game {}: {}", game_id_str, e),
                    },
                );
                ctx.spawn(actor_fut);
            }
            WsMessage::Clock { .. } | WsMessage::End { .. } => {
                // BE-149/BE-150: clients never dictate clocks or results.
                warn!("Ignoring player-supplied Clock/End frame in game {}", self.game_id);
            }
            WsMessage::Eval { .. } => {
                // Evaluation updates are spectator-facing only; skip the
                // player lobby entirely and go straight to Redis.
                self.redis
                    .publish_fire_and_forget(&self.game_id, &ws_msg);
            }
            _ => {
                // Chat/SpectatorCount/ReconnectToken/Error aren't expected
                // as inbound player messages; ignore rather than error to
                // stay tolerant of client/version skew.
            }
        }
    }

    fn reject_move(&self, ctx: &mut ws::WebsocketContext<Self>, message: String) {
        let _ = ctx.address().try_send(WsMessage::Error {
            code: 400,
            message,
        });
    }

    /// Publish a player event to the in-process lobby and to Redis.
    fn fan_out(&self, ws_msg: WsMessage) {
        self.lobby.do_send(Broadcast {
            game_id: self.game_id.clone(),
            message: ws_msg.clone(),
        });
        // Single publish per move/clock/end event, non-blocking.
        self.redis.publish_fire_and_forget(&self.game_id, &ws_msg);
    }

    /// Spectator-originated message handling. Only chat is accepted, and it
    /// is published directly to the Redis fan-out channel — it never
    /// touches `LobbyState` or the core game actor loop, per the issue's
    /// "what not to do" constraint.
    ///
    /// Chat is moderated *before* it is published: the local trie filter runs
    /// inline (no I/O, well inside the 5 ms budget), while the optional OpenAI
    /// pass runs on a background task afterwards, because it must never delay
    /// a broadcast. A message either goes out untouched, goes out with the
    /// offending words masked, or is dropped with a warning to the sender.
    fn handle_spectator_message(
        &mut self,
        ws_msg: WsMessage,
        ctx: &mut ws::WebsocketContext<Self>,
    ) {
        match ws_msg {
            WsMessage::Chat { message, .. } => {
                let now = moderation::unix_now();
                match self.moderator.review(&self.username, &message, now) {
                    ChatDecision::Publish { message, masked } => {
                        if masked > 0 {
                            warn!(
                                "Filtered chat from {} in game {}: {} word(s) masked",
                                self.username, self.game_id, masked
                            );
                            self.warn(
                                ctx,
                                moderation::ERR_MESSAGE_MASKED,
                                moderation::masked_warning(masked),
                            );
                        }
                        self.redis.publish_chat(
                            &self.game_id,
                            self.username.clone(),
                            message.clone(),
                        );
                        // Best-effort audit of what was published; a no-op
                        // unless OPENAI_API_KEY is configured.
                        self.audit_with_ai(message);
                    }
                    ChatDecision::Blocked { code, reason } => {
                        warn!(
                            "Blocked chat from {} in game {}: {}",
                            self.username, self.game_id, reason
                        );
                        self.warn(ctx, code, reason);
                    }
                    ChatDecision::Muted { code, reason, .. } => {
                        warn!(
                            "Dropped chat from muted user {} in game {}",
                            self.username, self.game_id
                        );
                        self.warn(ctx, code, reason);
                    }
                }
            }
            _ => {
                // Spectators can't submit moves, clocks, etc. Silently drop;
                // a malicious/broken client shouldn't be able to influence
                // game state or spam the lobby.
            }
        }
    }

    /// Send a moderation warning back to the sender of the message.
    fn warn(&self, ctx: &mut ws::WebsocketContext<Self>, code: u16, message: String) {
        if let Err(e) = ctx.address().try_send(WsMessage::Error { code, message }) {
            warn!("Could not deliver moderation warning: {}", e);
        }
    }

    /// Hand an already-published message to the optional AI pass. The call is
    /// fire-and-forget: a slow or failing third party must never show up as
    /// chat latency, and a flag records an offence against the next message
    /// rather than recalling this one.
    fn audit_with_ai(&self, message: String) {
        if self.moderator.ai().is_none() {
            return;
        }
        let moderator = self.moderator.clone();
        let username = self.username.clone();
        let game_id = self.game_id.clone();
        actix::spawn(async move {
            if moderator.audit(&username, &message).await.is_some() {
                warn!(
                    "Muted {} in match chat after an OpenAI moderation flag (game {})",
                    username, game_id
                );
            }
        });
    }
}

impl Handler<WsMessage> for WsSession {
    type Result = ();

    fn handle(&mut self, msg: WsMessage, ctx: &mut ws::WebsocketContext<Self>) {
        // Serialize message and inject version field
        let mut val = serde_json::to_value(&msg).unwrap();
        if let Value::Object(ref mut m) = val {
            m.insert("version".into(), json!("1.0"));
        }
        let text = serde_json::to_string(&val).unwrap();
        ctx.text(text);
    }
}

/// Disconnect a spectator whose bounded outbound queue overflowed (see the
/// backpressure policy in `redis_broadcast.rs`).
impl Handler<SpectatorDisconnect> for WsSession {
    type Result = ();

    fn handle(&mut self, msg: SpectatorDisconnect, ctx: &mut ws::WebsocketContext<Self>) {
        warn!(
            "Disconnecting backpressured spectator from game {}: outbound queue overflowed",
            msg.game_id
        );
        if let Some(subscription) = self.redis_sub_task.take() {
            subscription.abort();
        }
        ctx.close(Some(ws::CloseReason {
            code: ws::CloseCode::Again,
            description: Some("spectator outbound queue overflowed".to_string()),
        }));
        ctx.stop();
    }
}

/// WebSocket route handler with auth and reconnection support.
///
/// Spectator vs. player is selected via `?role=spectator` (default: player).
///// Spectators still authenticate (so we know who's chatting / for
/// abuse-mitigation and stats) but are never registered with `LobbyState`.
<<<<<<< HEAD

=======
pub async fn ws_route(
    req: HttpRequest,
    stream: web::Payload,
    lobby: web::Data<Addr<LobbyState>>,
    redis: web::Data<RedisBroadcaster>,
    connection_tracker: web::Data<Addr<ConnectionStateTracker>>,
    ticket_redis_pool: Option<web::Data<deadpool_redis::Pool>>,
    db_pool: Option<web::Data<DbPool>>,
) -> Result<HttpResponse, Error> {
    let auth_header = req
        .headers()
        .get("Authorization")
        .and_then(|h| h.to_str().ok());
    let mut reconnect_token: Option<String> = None;
    let mut ticket: Option<String> = None;
    let mut is_spectator = false;

    // Parse query string manually
    let query_string = req.query_string();
    if !query_string.is_empty() {
        for param in query_string.split('&') {
            if let Some((key, value)) = param.split_once('=') {
                match key {
                    "reconnect" => reconnect_token = Some(value.to_string()),
                    "ticket" => ticket = Some(value.to_string()),
                    "role" if value == "spectator" => is_spectator = true,
                    _ => {}
                }
            }
        }
    }

    let claims = if let Some(ticket) = ticket.as_deref() {
        let pool = ticket_redis_pool
            .as_ref()
            .ok_or_else(|| ErrorInternalServerError("WebSocket ticket storage unavailable"))?;
        let mut conn = pool
            .get()
            .await
            .map_err(|_| ErrorInternalServerError("WebSocket ticket storage unavailable"))?;

        // GET+DEL must be one indivisible Redis operation: concurrent upgrade
        // requests presenting the same ticket can result in only one success.
        let ticket_key = format!("ws_ticket:{}", ticket);
        let claims_json: Option<String> = ::redis::Script::new(
            "local value = redis.call('GET', KEYS[1]); if value then redis.call('DEL', KEYS[1]); end; return value",
        )
        .key(ticket_key)
        .invoke_async(&mut conn)
        .await
        .map_err(|_| ErrorInternalServerError("Failed to consume WebSocket ticket"))?;

        let claims_json =
            claims_json.ok_or_else(|| ErrorUnauthorized("Invalid or expired WebSocket ticket"))?;
        let claims: Claims = serde_json::from_str(&claims_json)
            .map_err(|_| ErrorUnauthorized("Invalid WebSocket ticket"))?;
        if claims.token_type != TokenType::Access {
            return Err(ErrorUnauthorized("Invalid WebSocket ticket"));
        }
        if let Some(reconnect_token) = reconnect_token.as_deref() {
            match validate_reconnect_token(reconnect_token) {
                Ok(reconnect_claims)
                    if reconnect_claims.user_id == claims.user_id
                        && reconnect_claims.player_id == claims.player_id =>
                {
                    reconnect_claims
                }
                Ok(_) => {
                    return Err(ErrorUnauthorized(
                        "WebSocket ticket does not match reconnect token",
                    ));
                }
                // A valid, newly-issued ticket is sufficient for reconnecting
                // when the older short-lived reconnect token has expired.
                Err(_) => claims,
            }
        } else {
            claims
        }
    } else if let Some(ref reconnect_token_str) = reconnect_token {
        // Preserve reconnect-token-only clients predating WebSocket tickets.
        validate_reconnect_token(reconnect_token_str)?
    } else {
        // Validate regular JWT token from header
        if let Some(header) = auth_header {
            if !header.starts_with("Bearer ") {
                return Err(ErrorUnauthorized("Invalid authorization token format"));
            }
            let token = &header[7..];
            validate_access_token(token)?
        } else {
            return Err(ErrorUnauthorized("Missing authorization token"));
        }
    };

    let game_id = req.match_info().get("game_id").unwrap_or("").to_string();
    let session_id = Uuid::new_v4().to_string();

    // BE-200: cap frame and message size to 16 KiB — well above the largest
    // legitimate chess message (full board sync) and far below the default
    // that would let a client allocate unbounded server memory.
    const MAX_WS_FRAME_SIZE: usize = 16 * 1024; // 16 KiB

    ws::WsResponseBuilder::new(
        WsSession {
            game_id,
            lobby: lobby.get_ref().clone(),
            connection_tracker: connection_tracker.get_ref().clone(),
            redis: redis.get_ref().clone(),
            moderator: ChatModerator::global(),
            hb: std::time::Instant::now(),
            user_id: claims.user_id,
            player_id: claims.player_id,
            username: claims.username,
            session_id,
            is_spectator,
            redis_sub_task: None,
            move_order: MoveOrderGuard::new(),
            db_pool: db_pool.map(|p| p.get_ref().clone()),
            white_time_ms: 0,
            black_time_ms: 0,
            last_move_ms: 0,
            clocks_initialized: false,
            session_limiter: crate::rate_limiter::SessionRateLimiter::new(
                crate::rate_limiter::SessionRateLimitConfig::default(),
            ),
        },
        &req,
        stream,
    )
    .frame_size(MAX_WS_FRAME_SIZE)
    .start()
}

/// Validate access token
>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
fn validate_access_token(token: &str) -> Result<Claims, Error> {
    let secret =
        env::var("JWT_SECRET_KEY").unwrap_or_else(|_| "development_secret_key".to_string());
    let validation = Validation::new(Algorithm::HS256);
    let token_data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map_err(|_| ErrorUnauthorized("Invalid or expired token"))?;

    // Ensure it's an access token
    if token_data.claims.token_type != TokenType::Access {
        return Err(ErrorUnauthorized("Invalid token type"));
    }

    Ok(token_data.claims)
}

/// Validate reconnection token
fn validate_reconnect_token(token: &str) -> Result<Claims, Error> {
    let secret =
        env::var("JWT_SECRET_KEY").unwrap_or_else(|_| "development_secret_key".to_string());
    let validation = Validation::new(Algorithm::HS256);
    let token_data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map_err(|_| ErrorUnauthorized("Invalid or expired reconnection token"))?;

    // Ensure it's a reconnection token
    if token_data.claims.token_type != TokenType::Reconnect {
        return Err(ErrorUnauthorized("Invalid token type"));
    }

    // Check if reconnection token has JTI (session identifier)
    if token_data.claims.jti.is_none() {
        return Err(ErrorUnauthorized("Invalid reconnection token format"));
    }

    Ok(token_data.claims)
}

// Unit tests for LobbyState and session
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    struct TestRecipient {
        tx: tokio::sync::mpsc::UnboundedSender<WsMessage>,
    }

    impl Actor for TestRecipient {
        type Context = Context<Self>;
    }

    impl Handler<WsMessage> for TestRecipient {
        type Result = ();

        fn handle(&mut self, msg: WsMessage, _: &mut Context<Self>) {
            let _ = self.tx.send(msg);
        }
    }

    #[actix_web::test]
    async fn test_broadcast_to_two_clients() {
        let lobby = LobbyState::new().start();
        let (tx1, mut rx1) = unbounded_channel();
        let (tx2, mut rx2) = unbounded_channel();
        let recipient1 = TestRecipient { tx: tx1 }.start().recipient();
        let recipient2 = TestRecipient { tx: tx2 }.start().recipient();
        let game_id = "game123".to_string();

        lobby
            .send(Connect {
                game_id: game_id.clone(),
                addr: recipient1.clone(),
            })
            .await
            .unwrap();
        lobby
            .send(Connect {
                game_id: game_id.clone(),
                addr: recipient2.clone(),
            })
            .await
            .unwrap();

        let msg = WsMessage::Clock {
            white: 60,
            black: 60,
        };
        lobby
            .send(Broadcast {
                game_id: game_id.clone(),
                message: msg.clone(),
            })
            .await
            .unwrap();

        let received1 = rx1.recv().await.unwrap();
        let received2 = rx2.recv().await.unwrap();
        assert_eq!(received1, msg);
        assert_eq!(received2, msg);
    }

    #[actix_web::test]
    async fn test_websocket_drop_and_reconnect() {
        let connection_tracker = ConnectionStateTracker::new(None).start();

        let player1_id = Uuid::new_v4();
        let player2_id = Uuid::new_v4();
        let game_id = Uuid::new_v4().to_string();

        let (tx2, mut rx2) = unbounded_channel();
        let test_recipient = TestRecipient { tx: tx2 }.start();
        let player2_addr = test_recipient.recipient();

        connection_tracker.do_send(PlayerReconnected {
            game_id: game_id.clone(),
            player_id: player2_id,
            addr: player2_addr,
        });

        let (tx1, _rx1) = unbounded_channel();
        let test_recipient1 = TestRecipient { tx: tx1 }.start();
        let player1_addr = test_recipient1.recipient();

        connection_tracker.do_send(PlayerReconnected {
            game_id: game_id.clone(),
            player_id: player1_id,
            addr: player1_addr,
        });

        let status1 = connection_tracker
            .send(GetPlayerStatus {
                game_id: game_id.clone(),
                player_id: player1_id,
            })
            .await
            .unwrap()
            .unwrap();
        let status2 = connection_tracker
            .send(GetPlayerStatus {
                game_id: game_id.clone(),
                player_id: player2_id,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status1.status, ConnectionStatus::Connected);
        assert_eq!(status2.status, ConnectionStatus::Connected);

        connection_tracker.do_send(PlayerDisconnected {
            game_id: game_id.clone(),
            player_id: player1_id,
        });

        let msg = tokio::time::timeout(std::time::Duration::from_millis(100), rx2.recv()).await;
        assert!(msg.is_ok());
        if let Ok(Some(WsMessage::OpponentDisconnected(payload))) = msg {
            assert_eq!(payload.grace_seconds_left, 60);
        } else {
            panic!("Expected OpponentDisconnected message");
        }

        let status1 = connection_tracker
            .send(GetPlayerStatus {
                game_id: game_id.clone(),
                player_id: player1_id,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status1.status, ConnectionStatus::Reconnecting);
        assert!(status1.has_grace_timer);

        tokio::time::sleep(std::time::Duration::from_secs(10)).await;

        let (tx1_new, _rx1_new) = unbounded_channel();
        let test_recipient1_new = TestRecipient { tx: tx1_new }.start();
        let player1_new_addr = test_recipient1_new.recipient();

        connection_tracker.do_send(PlayerReconnected {
            game_id: game_id.clone(),
            player_id: player1_id,
            addr: player1_new_addr,
        });

        let msg = tokio::time::timeout(std::time::Duration::from_millis(100), rx2.recv()).await;
        assert!(msg.is_ok());
        if let Ok(Some(WsMessage::OpponentReconnected)) = msg {
        } else {
            panic!("Expected OpponentReconnected message");
        }

        let status1 = connection_tracker
            .send(GetPlayerStatus {
                game_id: game_id.clone(),
                player_id: player1_id,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status1.status, ConnectionStatus::Connected);
        assert!(!status1.has_grace_timer);
    }

    #[actix_web::test]
    async fn test_grace_period_expiry() {
        let connection_tracker = ConnectionStateTracker::new(None).start();

        let player1_id = Uuid::new_v4();
        let player2_id = Uuid::new_v4();
        let game_id = Uuid::new_v4().to_string();

        let (tx2, _rx2) = unbounded_channel();
        let test_recipient = TestRecipient { tx: tx2 }.start();
        connection_tracker.do_send(PlayerReconnected {
            game_id: game_id.clone(),
            player_id: player2_id,
            addr: test_recipient.recipient(),
        });

        let (tx1, _rx1) = unbounded_channel();
        let test_recipient1 = TestRecipient { tx: tx1 }.start();
        connection_tracker.do_send(PlayerReconnected {
            game_id: game_id.clone(),
            player_id: player1_id,
            addr: test_recipient1.recipient(),
        });

        connection_tracker.do_send(PlayerDisconnected {
            game_id: game_id.clone(),
            player_id: player1_id,
        });

        let status1 = connection_tracker
            .send(GetPlayerStatus {
                game_id: game_id.clone(),
                player_id: player1_id,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status1.status, ConnectionStatus::Reconnecting);

        connection_tracker.do_send(GracePeriodExpired {
            game_id: game_id.clone(),
            player_id: player1_id,
        });

        let status1 = connection_tracker
            .send(GetPlayerStatus {
                game_id: game_id.clone(),
                player_id: player1_id,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status1.status, ConnectionStatus::Disconnected);
        assert!(!status1.session_is_active);
    }

    #[actix_web::test]
    async fn test_lobby_only_ever_holds_explicitly_connected_recipients() {
        let lobby = LobbyState::new().start();
        let (tx1, _rx1) = unbounded_channel();
        let recipient1 = TestRecipient { tx: tx1 }.start().recipient();
        let game_id = "game456".to_string();

        lobby
            .send(Connect {
                game_id: game_id.clone(),
                addr: recipient1.clone(),
            })
            .await
            .unwrap();

        lobby
            .send(Broadcast {
                game_id: "unknown-game".to_string(),
                message: WsMessage::Clock { white: 1, black: 1 },
            })
            .await
            .unwrap();

        lobby
            .send(Disconnect {
                game_id,
                addr: recipient1,
            })
            .await
            .unwrap();
    }
}
        }