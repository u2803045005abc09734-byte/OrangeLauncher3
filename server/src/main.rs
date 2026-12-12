use std::{env, net::SocketAddr};

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use chrono::{DateTime, Duration, Utc};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};
use uuid::Uuid;

const DUMMY_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$YmFkIHNhbHQh$DqHGwv6NQV0VcaJi7jeF1E8IpfMXmXcpq4r2kKyqpXk";

/// Largest accepted cape PNG. HD capes compress well; 16 MiB is enough for 8192x4096 artwork.
const MAX_CAPE_BYTES: usize = 16 * 1024 * 1024;
/// Widest accepted cape texture (the height is half of it): 8192x4096 is far sharper than the game can show.
const MAX_CAPE_WIDTH: u32 = 8192;

#[derive(Clone)]
struct AppState {
    pool: PgPool,
    session_ttl_days: i64,
    minecraft_http: reqwest::Client,
    /// Where the Minecraft access token is verified (overridable with MINECRAFT_PROFILE_URL for tests).
    minecraft_profile_url: String,
}

/// Small in-memory fixed-window rate limiter (per client IP). Protects against brute force and flooding.
#[derive(Clone, Default)]
struct RateLimiter {
    hits: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<(String, bool), (std::time::Instant, u32)>>,
    >,
}

const RATE_WINDOW_SECS: u64 = 60;
const RATE_LIMIT_GENERAL: u32 = 240;
const RATE_LIMIT_AUTH: u32 = 20;

impl RateLimiter {
    fn allow(&self, client: &str, auth_route: bool) -> bool {
        let limit = if auth_route {
            RATE_LIMIT_AUTH
        } else {
            RATE_LIMIT_GENERAL
        };
        let now = std::time::Instant::now();
        let Ok(mut hits) = self.hits.lock() else {
            return true;
        };
        if hits.len() > 20_000 {
            hits.retain(|_, (start, _)| now.duration_since(*start).as_secs() < RATE_WINDOW_SECS);
        }
        let entry = hits
            .entry((client.to_owned(), auth_route))
            .or_insert((now, 0));
        if now.duration_since(entry.0).as_secs() >= RATE_WINDOW_SECS {
            *entry = (now, 0);
        }
        entry.1 += 1;
        entry.1 <= limit
    }
}

async fn rate_limit(
    State(limiter): State<RateLimiter>,
    request: Request,
    next: middleware::Next,
) -> Response {
    let client = request
        .headers()
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(|value| value.trim().to_owned())
        .unwrap_or_else(|| "unknown".to_owned());
    let auth_route = request.uri().path().starts_with("/v1/auth/");
    if !limiter.allow(&client, auth_route) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            "Too many requests, slow down.",
        )
            .into_response();
    }
    next.run(request).await
}

#[derive(Clone)]
struct AuthContext {
    user_id: Uuid,
    token_hash: Vec<u8>,
}

#[derive(Debug)]
struct ApiError(StatusCode, &'static str);

impl ApiError {
    fn bad_request(message: &'static str) -> Self {
        Self(StatusCode::BAD_REQUEST, message)
    }

    fn unauthorized() -> Self {
        Self(StatusCode::UNAUTHORIZED, "invalid username or password")
    }

    fn minecraft_unauthorized() -> Self {
        Self(
            StatusCode::UNAUTHORIZED,
            "Minecraft session is invalid or expired; sign in again",
        )
    }

    fn bad_gateway() -> Self {
        Self(
            StatusCode::BAD_GATEWAY,
            "could not verify the Minecraft profile; try again",
        )
    }

    fn not_found(message: &'static str) -> Self {
        Self(StatusCode::NOT_FOUND, message)
    }

    fn conflict(message: &'static str) -> Self {
        Self(StatusCode::CONFLICT, message)
    }

    fn internal() -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
    }
}

#[derive(Serialize)]
struct ErrorBody {
    error: &'static str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = (self.0, self.1);
        (status, Json(ErrorBody { error: message })).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(?error, "database operation failed");
        Self::internal()
    }
}

type ApiResult<T> = Result<T, ApiError>;

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

#[derive(Deserialize)]
struct FriendRequestInput {
    username: String,
}

#[derive(Deserialize)]
struct UserSearch {
    q: String,
}

#[derive(Deserialize)]
struct PresenceQuery {
    uuids: String,
}

#[derive(Deserialize)]
struct MinecraftProfile {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct PublicUser {
    id: Uuid,
    username: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct AuthResponse {
    access_token: String,
    token_type: &'static str,
    expires_at: DateTime<Utc>,
    user: PublicUser,
}

#[derive(Serialize)]
struct FriendRequestView {
    id: Uuid,
    username: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct SentRequestView {
    id: Uuid,
    username: String,
    status: &'static str,
}

#[derive(Serialize)]
struct StatusResponse {
    status: &'static str,
}

#[derive(Serialize)]
struct CapeInfo {
    published: bool,
    updated_at: Option<DateTime<Utc>>,
    texture_url: Option<String>,
}

#[derive(Serialize)]
struct PublicCape {
    minecraft_uuid: Uuid,
    username: String,
    updated_at: DateTime<Utc>,
    texture_url: String,
}

#[derive(Serialize)]
struct CapeListResponse {
    capes: Vec<PublicCape>,
}

#[derive(Serialize)]
struct PresenceResponse {
    online_uuids: Vec<Uuid>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let database_url = env::var("DATABASE_URL")?;
    let bind_addr: SocketAddr = env::var("BIND_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".to_owned())
        .parse()?;
    let session_ttl_days = env::var("SESSION_TTL_DAYS")
        .unwrap_or_else(|_| "30".to_owned())
        .parse::<i64>()?
        .clamp(1, 90);

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&database_url)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;

    let minecraft_http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .user_agent("OrangeClient/1.0")
        .build()?;

    let minecraft_profile_url = env::var("MINECRAFT_PROFILE_URL")
        .unwrap_or_else(|_| "https://api.minecraftservices.com/minecraft/profile".to_owned());

    let state = AppState {
        pool,
        session_ttl_days,
        minecraft_http,
        minecraft_profile_url,
    };

    let protected_routes = Router::new()
        .route("/v1/me", get(me))
        .route("/v1/auth/logout", post(logout))
        .route("/v1/users/search", get(search_users))
        .route("/v1/friends", get(list_friends))
        .route(
            "/v1/friends/requests",
            get(list_incoming_requests).post(send_friend_request),
        )
        .route(
            "/v1/friends/requests/{request_id}/accept",
            post(accept_friend_request),
        )
        .route(
            "/v1/friends/requests/{request_id}/reject",
            post(reject_friend_request),
        )
        .route("/v1/friends/{friend_id}", delete(remove_friend))
        .route("/v1/client/heartbeat", post(client_heartbeat))
        .route(
            "/v1/capes/me",
            get(get_my_cape)
                .put(upload_cape)
                .delete(delete_my_cape)
                // Only the cape upload may be large; every other route keeps axum's small default limit.
                .layer(DefaultBodyLimit::max(MAX_CAPE_BYTES)),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));

    let allowed_origins =
        env::var("ORANGE_CORS_ORIGINS").unwrap_or_else(|_| "http://localhost:3000".to_owned());
    let origins: Vec<HeaderValue> = allowed_origins
        .split(',')
        .filter_map(|origin| origin.trim().parse::<HeaderValue>().ok())
        .collect();
    if origins.is_empty() {
        return Err("ORANGE_CORS_ORIGINS must contain at least one valid origin".into());
    }

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    let app = Router::new()
        .route("/health", get(health))
        .route("/v1/auth/register", post(register))
        .route("/v1/auth/login", post(login))
        .route("/v1/auth/minecraft", post(minecraft_login))
        .route("/v1/client/presence", get(client_presence))
        .route("/v1/capes", get(list_public_capes))
        .route("/v1/capes/player/{minecraft_uuid}", get(get_public_cape))
        .merge(protected_routes)
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            RateLimiter::default(),
            rate_limit,
        ))
        .layer(TraceLayer::new_for_http())
        .layer(cors);

    let listener = tokio::net::TcpListener::bind(bind_addr).await?;
    tracing::info!(%bind_addr, "Orange API listening");
    axum::serve(listener, app).await?;

    Ok(())
}

async fn health(State(state): State<AppState>) -> ApiResult<Json<StatusResponse>> {
    sqlx::query("SELECT 1").execute(&state.pool).await?;
    Ok(Json(StatusResponse { status: "ok" }))
}

async fn register(
    State(state): State<AppState>,
    Json(input): Json<Credentials>,
) -> ApiResult<(StatusCode, Json<AuthResponse>)> {
    let username = input.username.trim().to_owned();
    if !valid_username(&username) {
        return Err(ApiError::bad_request(
            "username must be 3-16 characters using letters, numbers or underscores",
        ));
    }
    if !(10..=128).contains(&input.password.as_bytes().len()) {
        return Err(ApiError::bad_request(
            "password must contain between 10 and 128 bytes",
        ));
    }

    let password_hash = hash_password(input.password).await?;
    let normalized = username.to_ascii_lowercase();

    let created = sqlx::query_as::<_, (Uuid, DateTime<Utc>)>(
        "INSERT INTO users (id, username, username_normalized, password_hash)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (username_normalized) DO NOTHING
         RETURNING id, created_at",
    )
    .bind(Uuid::new_v4())
    .bind(&username)
    .bind(&normalized)
    .bind(password_hash)
    .fetch_optional(&state.pool)
    .await?;

    let Some((user_id, created_at)) = created else {
        return Err(ApiError::conflict("that username is already taken"));
    };

    let (access_token, expires_at) = create_session(&state, user_id).await?;
    Ok((
        StatusCode::CREATED,
        Json(AuthResponse {
            access_token,
            token_type: "Bearer",
            expires_at,
            user: PublicUser {
                id: user_id,
                username,
                created_at,
            },
        }),
    ))
}

async fn login(
    State(state): State<AppState>,
    Json(input): Json<Credentials>,
) -> ApiResult<Json<AuthResponse>> {
    let normalized = input.username.trim().to_ascii_lowercase();
    let user = sqlx::query_as::<_, (Uuid, String, Option<String>, DateTime<Utc>)>(
        "SELECT id, username, password_hash, created_at
         FROM users
         WHERE username_normalized = $1",
    )
    .bind(normalized)
    .fetch_optional(&state.pool)
    .await?;

    let (user_id, username, password_hash, created_at, exists) = match user {
        Some((id, name, hash, created)) => (
            id,
            name,
            hash.unwrap_or_else(|| DUMMY_PASSWORD_HASH.to_owned()),
            created,
            true,
        ),
        None => (
            Uuid::nil(),
            String::new(),
            DUMMY_PASSWORD_HASH.to_owned(),
            Utc::now(),
            false,
        ),
    };

    let password_matches = verify_password(input.password, password_hash).await;
    if !exists || !password_matches {
        return Err(ApiError::unauthorized());
    }

    let (access_token, expires_at) = create_session(&state, user_id).await?;
    Ok(Json(AuthResponse {
        access_token,
        token_type: "Bearer",
        expires_at,
        user: PublicUser {
            id: user_id,
            username,
            created_at,
        },
    }))
}

/// Exchanges a live Minecraft Services access token for an Orange session.
/// The token is only used for this profile verification request and is never stored.
async fn minecraft_login(
    State(state): State<AppState>,
    request: Request,
) -> ApiResult<Json<AuthResponse>> {
    let minecraft_token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty() && value.len() <= 8192)
        .ok_or(ApiError::minecraft_unauthorized())?;

    let response = state
        .minecraft_http
        .get(&state.minecraft_profile_url)
        .bearer_auth(minecraft_token)
        .send()
        .await
        .map_err(|error| {
            tracing::warn!(%error, "minecraft login: the profile service could not be reached");
            ApiError::bad_gateway()
        })?;

    if response.status() == StatusCode::UNAUTHORIZED || response.status() == StatusCode::FORBIDDEN {
        tracing::warn!(status = %response.status(), "minecraft login: the Minecraft token was rejected");
        return Err(ApiError::minecraft_unauthorized());
    }
    if !response.status().is_success() {
        tracing::warn!(status = %response.status(), "minecraft login: the profile service answered with an error");
        return Err(ApiError::bad_gateway());
    }

    let profile = response.json::<MinecraftProfile>().await.map_err(|error| {
        tracing::warn!(%error, "minecraft login: the profile answer could not be read");
        ApiError::bad_gateway()
    })?;
    if !valid_username(&profile.name) {
        tracing::warn!("minecraft login: the profile name is not a valid Minecraft name");
        return Err(ApiError::minecraft_unauthorized());
    }
    let minecraft_uuid =
        Uuid::parse_str(&profile.id).map_err(|_| ApiError::minecraft_unauthorized())?;
    let username_normalized = profile.name.to_ascii_lowercase();

    let mut tx = state.pool.begin().await?;

    // The Minecraft token proves who owns this name right now, so that owner wins. Any other account that
    // still holds the name is either an old password account that was registered without proof, or the
    // account of a player who has since renamed on Mojang's side. It is not deleted and keeps all its
    // data, it only gets a different (generated) name so that the verified player can sign in.
    let name_owner = sqlx::query_as::<_, (Uuid, String, Option<Uuid>)>(
        "SELECT id, username, minecraft_uuid FROM users WHERE username_normalized = $1 FOR UPDATE",
    )
    .bind(&username_normalized)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((owner_id, owner_name, owner_uuid)) = name_owner
        && owner_uuid != Some(minecraft_uuid)
    {
        let freed_name = freed_username(&owner_name, owner_id);
        sqlx::query("UPDATE users SET username = $2, username_normalized = $3 WHERE id = $1")
            .bind(owner_id)
            .bind(&freed_name)
            .bind(freed_name.to_ascii_lowercase())
            .execute(&mut *tx)
            .await?;
        tracing::info!(
            legacy_password_account = owner_uuid.is_none(),
            "minecraft login: moved an older account out of the way of the verified owner of its name"
        );
    }

    let (user_id, created_at) = sqlx::query_as::<_, (Uuid, DateTime<Utc>)>(
        "INSERT INTO users (id, username, username_normalized, password_hash, minecraft_uuid)
         VALUES ($1, $2, $3, NULL, $4)
         ON CONFLICT (minecraft_uuid) DO UPDATE
            SET username = EXCLUDED.username,
                username_normalized = EXCLUDED.username_normalized
         RETURNING id, created_at",
    )
    .bind(Uuid::new_v4())
    .bind(&profile.name)
    .bind(&username_normalized)
    .bind(minecraft_uuid)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let (access_token, expires_at) = create_session(&state, user_id).await?;
    tracing::info!("minecraft login: signed in a verified player");
    Ok(Json(AuthResponse {
        access_token,
        token_type: "Bearer",
        expires_at,
        user: PublicUser {
            id: user_id,
            username: profile.name,
            created_at,
        },
    }))
}

/// A name for an older account that has to make room: at most 16 characters (the database limit), unique
/// because it carries the start of the account id, and clearly generated.
fn freed_username(old_name: &str, id: Uuid) -> String {
    let suffix = id.simple().to_string();
    let keep: String = old_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    format!("{keep}_{}", &suffix[..8])
}

async fn require_auth(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> ApiResult<Response> {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty())
        .ok_or(ApiError(
            StatusCode::UNAUTHORIZED,
            "a Bearer access token is required",
        ))?;

    let token_hash = token_digest(token);
    let user_id = sqlx::query_scalar::<_, Uuid>(
        "SELECT user_id FROM sessions
         WHERE token_hash = $1 AND expires_at > now()",
    )
    .bind(&token_hash)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError(
        StatusCode::UNAUTHORIZED,
        "access token is invalid or expired",
    ))?;

    request.extensions_mut().insert(AuthContext {
        user_id,
        token_hash,
    });
    Ok(next.run(request).await)
}

async fn me(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<PublicUser>> {
    let user = sqlx::query_as::<_, (Uuid, String, DateTime<Utc>)>(
        "SELECT id, username, created_at FROM users WHERE id = $1",
    )
    .bind(auth.user_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::not_found("user not found"))?;

    Ok(Json(PublicUser {
        id: user.0,
        username: user.1,
        created_at: user.2,
    }))
}

async fn logout(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<StatusCode> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(auth.token_hash)
        .execute(&state.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn search_users(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<UserSearch>,
) -> ApiResult<Json<Vec<PublicUser>>> {
    let search = query.q.trim().to_ascii_lowercase();
    if !(2..=16).contains(&search.len())
        || !search
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(ApiError::bad_request(
            "search query must be 2-16 letters, numbers or underscores",
        ));
    }

    let users = sqlx::query_as::<_, (Uuid, String, DateTime<Utc>)>(
        "SELECT id, username, created_at
         FROM users
         WHERE id <> $1 AND position($2 in username_normalized) = 1
         ORDER BY username_normalized
         LIMIT 20",
    )
    .bind(auth.user_id)
    .bind(search)
    .fetch_all(&state.pool)
    .await?;

    Ok(Json(
        users
            .into_iter()
            .map(|(id, username, created_at)| PublicUser {
                id,
                username,
                created_at,
            })
            .collect(),
    ))
}

async fn send_friend_request(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(input): Json<FriendRequestInput>,
) -> ApiResult<(StatusCode, Json<SentRequestView>)> {
    let username = input.username.trim().to_ascii_lowercase();
    if !valid_username(&username) {
        return Err(ApiError::bad_request("invalid username"));
    }

    let target = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, username FROM users WHERE username_normalized = $1",
    )
    .bind(username)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::not_found("Orange user not found"))?;

    if target.0 == auth.user_id {
        return Err(ApiError::bad_request("you cannot add yourself"));
    }

    let already_friends = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
            SELECT 1 FROM friendships
            WHERE (user_a = $1 AND user_b = $2)
               OR (user_a = $2 AND user_b = $1)
         )",
    )
    .bind(auth.user_id)
    .bind(target.0)
    .fetch_one(&state.pool)
    .await?;
    if already_friends {
        return Err(ApiError::conflict("you are already friends"));
    }

    let request_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
            SELECT 1 FROM friend_requests
            WHERE (sender_id = $1 AND recipient_id = $2)
               OR (sender_id = $2 AND recipient_id = $1)
         )",
    )
    .bind(auth.user_id)
    .bind(target.0)
    .fetch_one(&state.pool)
    .await?;
    if request_exists {
        return Err(ApiError::conflict("a friend request already exists"));
    }

    let request_id = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO friend_requests (id, sender_id, recipient_id)
         VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(auth.user_id)
    .bind(target.0)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::conflict("a friend request already exists"))?;

    Ok((
        StatusCode::CREATED,
        Json(SentRequestView {
            id: request_id,
            username: target.1,
            status: "pending",
        }),
    ))
}

async fn list_incoming_requests(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Vec<FriendRequestView>>> {
    let requests = sqlx::query_as::<_, (Uuid, String, DateTime<Utc>)>(
        "SELECT request.id, sender.username, request.created_at
         FROM friend_requests AS request
         JOIN users AS sender ON sender.id = request.sender_id
         WHERE request.recipient_id = $1
         ORDER BY request.created_at DESC",
    )
    .bind(auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    Ok(Json(
        requests
            .into_iter()
            .map(|(id, username, created_at)| FriendRequestView {
                id,
                username,
                created_at,
            })
            .collect(),
    ))
}

async fn accept_friend_request(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(request_id): Path<Uuid>,
) -> ApiResult<Json<StatusResponse>> {
    let mut transaction = state.pool.begin().await?;

    let sender_id = sqlx::query_scalar::<_, Uuid>(
        "DELETE FROM friend_requests
         WHERE id = $1 AND recipient_id = $2
         RETURNING sender_id",
    )
    .bind(request_id)
    .bind(auth.user_id)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::not_found("friend request not found"))?;

    let (user_a, user_b) = ordered_pair(sender_id, auth.user_id);
    sqlx::query(
        "INSERT INTO friendships (user_a, user_b)
         VALUES ($1, $2)
         ON CONFLICT DO NOTHING",
    )
    .bind(user_a)
    .bind(user_b)
    .execute(&mut *transaction)
    .await?;

    // A simultaneous request in the opposite direction is no longer needed.
    sqlx::query(
        "DELETE FROM friend_requests
         WHERE sender_id = $1 AND recipient_id = $2",
    )
    .bind(auth.user_id)
    .bind(sender_id)
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;
    Ok(Json(StatusResponse { status: "accepted" }))
}

async fn reject_friend_request(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(request_id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let result = sqlx::query("DELETE FROM friend_requests WHERE id = $1 AND recipient_id = $2")
        .bind(request_id)
        .bind(auth.user_id)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("friend request not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn list_friends(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Vec<PublicUser>>> {
    let friends = sqlx::query_as::<_, (Uuid, String, DateTime<Utc>)>(
        "SELECT friend.id, friend.username, friend.created_at
         FROM friendships AS friendship
         JOIN users AS friend
           ON friend.id = CASE
                WHEN friendship.user_a = $1 THEN friendship.user_b
                ELSE friendship.user_a
              END
         WHERE friendship.user_a = $1 OR friendship.user_b = $1
         ORDER BY friend.username_normalized",
    )
    .bind(auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    Ok(Json(
        friends
            .into_iter()
            .map(|(id, username, created_at)| PublicUser {
                id,
                username,
                created_at,
            })
            .collect(),
    ))
}

async fn remove_friend(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(friend_id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if friend_id == auth.user_id {
        return Err(ApiError::bad_request("invalid friend id"));
    }

    let (user_a, user_b) = ordered_pair(auth.user_id, friend_id);
    let result = sqlx::query("DELETE FROM friendships WHERE user_a = $1 AND user_b = $2")
        .bind(user_a)
        .bind(user_b)
        .execute(&state.pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("friendship not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Mark the authenticated, Minecraft-linked player as using Orange Client.
async fn client_heartbeat(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<StatusCode> {
    let updated = sqlx::query(
        "UPDATE users
         SET client_seen_at = now()
         WHERE id = $1 AND minecraft_uuid IS NOT NULL",
    )
    .bind(auth.user_id)
    .execute(&state.pool)
    .await?;

    if updated.rows_affected() == 0 {
        tracing::warn!(
            "heartbeat refused: the session belongs to an account without a Minecraft link"
        );
        return Err(ApiError::conflict(
            "link a verified Minecraft account before publishing Orange Client presence",
        ));
    }
    tracing::debug!("heartbeat");
    Ok(StatusCode::NO_CONTENT)
}

/// Returns only the supplied Minecraft UUIDs that sent an Orange heartbeat recently.
async fn client_presence(
    State(state): State<AppState>,
    Query(query): Query<PresenceQuery>,
) -> ApiResult<Json<PresenceResponse>> {
    let raw: Vec<&str> = query
        .uuids
        .split(',')
        .filter(|value| !value.is_empty())
        .collect();
    if raw.is_empty() || raw.len() > 80 {
        return Err(ApiError::bad_request(
            "presence lookup must contain between 1 and 80 UUIDs",
        ));
    }

    let mut uuids = Vec::with_capacity(raw.len());
    for value in raw {
        uuids.push(
            Uuid::parse_str(value)
                .map_err(|_| ApiError::bad_request("presence lookup contains an invalid UUID"))?,
        );
    }
    uuids.sort_unstable();
    uuids.dedup();
    let asked = uuids.len();

    let online_uuids = sqlx::query_scalar::<_, Uuid>(
        "SELECT minecraft_uuid
         FROM users
         WHERE minecraft_uuid = ANY($1)
           AND client_seen_at > now() - interval '90 seconds'",
    )
    .bind(uuids)
    .fetch_all(&state.pool)
    .await?;

    // Counts only, no names or ids: enough to see in the logs whether players find each other.
    tracing::info!(asked, online = online_uuids.len(), "presence lookup");
    Ok(Json(PresenceResponse { online_uuids }))
}

async fn get_my_cape(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<CapeInfo>> {
    let (minecraft_uuid, updated_at) = sqlx::query_as::<_, (Option<Uuid>, Option<DateTime<Utc>>)>(
        "SELECT users.minecraft_uuid, capes.updated_at
         FROM users
         LEFT JOIN capes ON capes.user_id = users.id
         WHERE users.id = $1",
    )
    .bind(auth.user_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::not_found("user not found"))?;

    let texture_url = match (minecraft_uuid, updated_at) {
        (Some(uuid), Some(updated)) => Some(format!(
            "/v1/capes/player/{uuid}?v={}",
            updated.timestamp_millis()
        )),
        _ => None,
    };

    Ok(Json(CapeInfo {
        published: updated_at.is_some(),
        updated_at,
        texture_url,
    }))
}

/// Publishes or replaces the account's single cape. Cape uploads must be valid PNGs of 64x32 or an HD multiple of it
/// (128x64, 256x128, ... up to 8192x4096).
async fn upload_cape(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<CapeInfo>> {
    let listed = params
        .get("private")
        .map(|v| v != "1" && v != "true")
        .unwrap_or(true);
    let content_type_is_png = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("image/png"))
        });
    if !content_type_is_png {
        return Err(ApiError::bad_request("cape uploads must use image/png"));
    }

    // Decoding a large PNG takes a moment of CPU time, so it does not run on the async worker threads.
    let to_check = body.clone();
    tokio::task::spawn_blocking(move || validate_cape_png(&to_check))
        .await
        .map_err(|_| ApiError::internal())??;

    let minecraft_uuid =
        sqlx::query_scalar::<_, Option<Uuid>>("SELECT minecraft_uuid FROM users WHERE id = $1")
            .bind(auth.user_id)
            .fetch_optional(&state.pool)
            .await?
            .flatten()
            .ok_or(ApiError::conflict(
                "sign in with a verified Microsoft Minecraft account before publishing a cape",
            ))?;

    // user_id is the primary key, so another upload replaces this player's current cape.
    let updated_at = sqlx::query_scalar::<_, DateTime<Utc>>(
        "INSERT INTO capes (user_id, texture, listed)
         VALUES ($1, $2, $3)
         ON CONFLICT (user_id) DO UPDATE
            SET texture = EXCLUDED.texture,
                listed = EXCLUDED.listed,
                updated_at = now()
         RETURNING updated_at",
    )
    .bind(auth.user_id)
    .bind(body.to_vec())
    .bind(listed)
    .fetch_one(&state.pool)
    .await?;

    Ok(Json(CapeInfo {
        published: true,
        updated_at: Some(updated_at),
        texture_url: Some(format!(
            "/v1/capes/player/{minecraft_uuid}?v={}",
            updated_at.timestamp_millis()
        )),
    }))
}

async fn delete_my_cape(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<StatusCode> {
    sqlx::query("DELETE FROM capes WHERE user_id = $1")
        .bind(auth.user_id)
        .execute(&state.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Public list of recently published community capes. Only verified Minecraft accounts
/// can publish, and the database enforces one cape per linked account.
async fn list_public_capes(State(state): State<AppState>) -> ApiResult<Json<CapeListResponse>> {
    let rows = sqlx::query_as::<_, (Uuid, String, DateTime<Utc>)>(
        "SELECT users.minecraft_uuid, users.username, capes.updated_at
         FROM capes
         JOIN users ON users.id = capes.user_id
         WHERE users.minecraft_uuid IS NOT NULL AND capes.listed
         ORDER BY capes.updated_at DESC
         LIMIT 100",
    )
    .fetch_all(&state.pool)
    .await?;

    let capes = rows
        .into_iter()
        .map(|(minecraft_uuid, username, updated_at)| PublicCape {
            minecraft_uuid,
            username,
            updated_at,
            texture_url: format!(
                "/v1/capes/player/{minecraft_uuid}?v={}",
                updated_at.timestamp_millis()
            ),
        })
        .collect();

    Ok(Json(CapeListResponse { capes }))
}

/// Public texture endpoint used by Orange Client players to fetch a published cape by UUID.
async fn get_public_cape(
    State(state): State<AppState>,
    Path(minecraft_uuid): Path<Uuid>,
) -> ApiResult<Response> {
    let texture = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT capes.texture
         FROM capes
         JOIN users ON users.id = capes.user_id
         WHERE users.minecraft_uuid = $1",
    )
    .bind(minecraft_uuid)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::not_found(
        "this Minecraft player has no published Orange cape",
    ))?;

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::CACHE_CONTROL, "public, max-age=60")
        .body(Body::from(texture))
        .map_err(|_| ApiError::internal())
}

/// Detect APNG animation-control chunks before decoding. The PNG crate decodes
/// static frames, so we must reject APNG explicitly rather than silently accepting
/// only its first frame.
fn contains_apng_chunks(data: &[u8]) -> bool {
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return false;
    }

    let mut offset = 8_usize;
    while offset.checked_add(12).is_some_and(|end| end <= data.len()) {
        let length = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        let Some(chunk_end) = offset
            .checked_add(12)
            .and_then(|start| start.checked_add(length))
        else {
            return false;
        };
        if chunk_end > data.len() {
            return false;
        }

        let chunk_type = &data[offset + 4..offset + 8];
        if chunk_type == b"acTL" || chunk_type == b"fcTL" || chunk_type == b"fdAT" {
            return true;
        }
        if chunk_type == b"IEND" {
            return false;
        }
        offset = chunk_end;
    }
    false
}

/// Validate the PNG container and decode the whole texture before storing it. The image is decoded row by row, so
/// even a very large cape never needs more memory than a single row.
fn validate_cape_png(data: &[u8]) -> ApiResult<()> {
    if data.is_empty() || data.len() > MAX_CAPE_BYTES {
        return Err(ApiError::bad_request("cape PNG must be 16 MiB or smaller"));
    }
    if contains_apng_chunks(data) {
        return Err(ApiError::bad_request("animated PNG capes are not allowed"));
    }

    let decoder = png::Decoder::new(std::io::Cursor::new(data));
    let mut reader = decoder
        .read_info()
        .map_err(|_| ApiError::bad_request("cape upload is not a valid PNG"))?;

    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if width < 64 || width > MAX_CAPE_WIDTH || width % 64 != 0 || height != width / 2 {
        return Err(ApiError::bad_request(
            "cape PNG must be 64x32 or an HD multiple of it (128x64, 256x128, ... up to 8192x4096)",
        ));
    }

    while reader
        .next_row()
        .map_err(|_| ApiError::bad_request("cape PNG data is corrupted"))?
        .is_some()
    {}

    Ok(())
}

async fn hash_password(password: String) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|_| ())
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(|_| ApiError::internal())
}

async fn verify_password(password: String, stored_hash: String) -> bool {
    tokio::task::spawn_blocking(move || {
        let Ok(parsed_hash) = PasswordHash::new(&stored_hash) else {
            return false;
        };
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed_hash)
            .is_ok()
    })
    .await
    .unwrap_or(false)
}

async fn create_session(state: &AppState, user_id: Uuid) -> ApiResult<(String, DateTime<Utc>)> {
    // Two independently generated UUIDs provide a high-entropy opaque bearer token.
    let token = format!("{}.{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let token_hash = token_digest(&token);
    let expires_at = Utc::now() + Duration::days(state.session_ttl_days);

    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, expires_at)
         VALUES ($1, $2, $3)",
    )
    .bind(token_hash)
    .bind(user_id)
    .bind(expires_at)
    .execute(&state.pool)
    .await?;

    Ok((token, expires_at))
}

fn token_digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn ordered_pair(first: Uuid, second: Uuid) -> (Uuid, Uuid) {
    if first < second {
        (first, second)
    } else {
        (second, first)
    }
}

fn valid_username(username: &str) -> bool {
    (3..=16).contains(&username.len())
        && username
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freed_names_fit_the_database_limits_and_differ_per_account() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        for old in ["Dark", "a_very_long_old_name", "___", "x"] {
            let name = freed_username(old, first);
            assert!((3..=16).contains(&name.chars().count()), "{name}");
            assert!(name.is_ascii());
        }
        assert_ne!(
            freed_username("Dark", first),
            freed_username("Dark", second)
        );
        assert!(freed_username("Dark", first).starts_with("Dark_"));
    }

    fn png_of(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("header");
            writer
                .write_image_data(&vec![0u8; (width * height * 4) as usize])
                .expect("pixels");
        }
        out
    }

    #[test]
    fn accepts_standard_and_hd_capes() {
        for width in [64, 128, 1024, 2048, 4096, 8192] {
            assert!(
                validate_cape_png(&png_of(width, width / 2)).is_ok(),
                "{width}x{} should be accepted",
                width / 2
            );
        }
    }

    #[test]
    fn rejects_other_shapes_and_damaged_files() {
        assert!(
            validate_cape_png(&png_of(100, 50)).is_err(),
            "not a multiple of 64"
        );
        assert!(
            validate_cape_png(&png_of(64, 64)).is_err(),
            "wrong proportions"
        );
        assert!(validate_cape_png(b"not a png").is_err());
        let mut damaged = png_of(1024, 512);
        damaged.truncate(damaged.len() - 20);
        assert!(validate_cape_png(&damaged).is_err(), "truncated image data");
    }
}
