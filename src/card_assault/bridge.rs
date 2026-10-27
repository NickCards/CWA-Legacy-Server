

use crate::game_server::{
    handlers::{
        character::CharacterType, lock_enforcer::CharacterLockRequest, minigame::MinigameType,
    },
    GameServer,
};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Error, ErrorKind, Result},
    net::SocketAddr,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

fn invalid(s: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, s)
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub player_guid: u64,
    pub stage_guid: i32,
    pub world_session: String,
}
#[derive(Serialize, Clone)]
struct Launch {
    request_id: String,
    player_guid: u64,
    stage_guid: i32,
    world_session: String,
}
#[derive(Deserialize)]
pub struct LaunchCredentials {
    pub ticket: u64,
    pub session_id: String,
}
struct Session {
    generation: String,
    stage: Option<i32>,
    pending: Option<Launch>,
}
#[derive(Default)]
struct Sessions {
    entries: BTreeMap<u64, Session>,
}
impl Sessions {
    fn begin(&mut self, guid: u64) {
        self.entries.insert(
            guid,
            Session {
                generation: uuid::Uuid::new_v4().to_string(),
                stage: None,
                pending: None,
            },
        );
    }
    fn valid(&self, identity: &Identity) -> bool {
        self.entries.get(&identity.player_guid).is_some_and(|s| {
            s.stage == Some(identity.stage_guid)
                && equal_secret(&s.generation, &identity.world_session)
        })
    }
    fn launch(&mut self, guid: u64, stage: i32) -> Result<Launch> {
        let s = self
            .entries
            .get_mut(&guid)
            .ok_or_else(|| invalid("World session is unavailable"))?;
        s.stage = Some(stage);
        if s.pending.as_ref().is_none_or(|p| p.stage_guid != stage) {

            s.generation = uuid::Uuid::new_v4().to_string();
            s.pending = Some(Launch {
                request_id: uuid::Uuid::new_v4().to_string(),
                player_guid: guid,
                stage_guid: stage,
                world_session: s.generation.clone(),
            });
        }
        Ok(s.pending.as_ref().unwrap().clone())
    }
}
static SESSIONS: LazyLock<Mutex<Sessions>> = LazyLock::new(|| Mutex::new(Sessions::default()));
static CHANGES: LazyLock<Mutex<BTreeSet<u64>>> = LazyLock::new(|| Mutex::new(BTreeSet::new()));
static PROGRESS: LazyLock<Mutex<BTreeSet<u64>>> = LazyLock::new(|| Mutex::new(BTreeSet::new()));

pub fn login(guid: u64) {
    SESSIONS.lock().unwrap().begin(guid);
}
pub fn logout(guid: u64) {
    SESSIONS.lock().unwrap().entries.remove(&guid);
}
pub fn leave(guid: u64) {
    if let Some(s) = SESSIONS.lock().unwrap().entries.get_mut(&guid) {
        s.stage = None;
        s.pending = None;
    }
}

pub fn valid_identity(identity: &Identity) -> bool {
    SESSIONS.lock().unwrap().valid(identity)
}
pub fn collection_changed(guid: u64) {
    super::inventory_view::changed(guid);

    let mut changes = CHANGES.lock().unwrap();
    if changes.len() < 4096 {
        changes.insert(guid);
    }
}
fn equal_secret(a: &str, b: &str) -> bool {
    if a.len() != b.len() || a.is_empty() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}
fn secret(name: &str) -> Result<String> {
    let s = std::env::var(name).map_err(|_| invalid("TCG bridge credential is missing"))?;
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("TCG bridge credential must be 64 hex characters"));
    }
    Ok(s)
}
fn private_url(raw: &str) -> Result<String> {
    let u = reqwest::Url::parse(raw).map_err(|_| invalid("Invalid TCG control URL"))?;
    let local = u
        .host_str()
        .and_then(|h| h.parse::<std::net::IpAddr>().ok())
        .is_some_and(|i| i.is_loopback());
    if u.scheme() != "http"
        || !local
        || !u.username().is_empty()
        || u.password().is_some()
        || u.path() != "/"
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err(invalid("TCG control URL must be a loopback HTTP origin"));
    }
    Ok(raw.trim_end_matches('/').to_owned())
}
struct Control {
    http: reqwest::Client,
    url: String,
    token: String,
}
impl Control {
    fn load() -> Result<Self> {
        let token = secret("CWA_TCG_CONTROL_TOKEN")?;
        let url = private_url(
            &std::env::var("CWA_TCG_CONTROL_URL")
                .map_err(|_| invalid("TCG control URL is missing"))?,
        )?;
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| invalid("Unable to initialize TCG bridge"))?;
        Ok(Self { http, url, token })
    }
    async fn post<B: Serialize>(&self, path: &str, body: &B) -> Result<reqwest::Response> {
        self.http
            .post(format!("{}{}", self.url, path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| invalid("Card Assault service is unavailable; please retry"))
    }
}
static CONTROL: LazyLock<std::result::Result<Control, String>> =
    LazyLock::new(|| Control::load().map_err(|e| e.to_string()));
fn control() -> Result<&'static Control> {
    CONTROL
        .as_ref()
        .map_err(|_| invalid("Card Assault bridge is not configured"))
}

pub fn selected_stage(game: &GameServer, guid: u64) -> Result<i32> {
    game.lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![guid],
            write_guids: vec![],
            character_consumer: |_, characters, _, _| {
                let c = characters
                    .get(&guid)
                    .ok_or_else(|| invalid("Unknown Card Assault player"))?;
                let CharacterType::Player(p) = &c.stats.character_type else {
                    return Err(invalid("Invalid Card Assault player"));
                };
                let status = p
                    .minigame_status
                    .as_ref()
                    .ok_or_else(|| invalid("No active Card Assault entry"))?;
                let stage = game
                    .minigames()
                    .stage_config(status.group.stage_group_guid, status.group.stage_guid)
                    .ok_or_else(|| invalid("Unknown Card Assault stage"))?;
                if !matches!(
                    stage.stage_config.minigame_type(),
                    MinigameType::CardAssault
                ) {
                    return Err(invalid("Launch requested outside Card Assault"));
                }
                Ok(status.group.stage_guid)
            },
        })
}
pub fn issue_ticket(game: &GameServer, guid: u64, stage: i32) -> Result<LaunchCredentials> {
    let request = SESSIONS.lock().unwrap().launch(guid, stage)?;

    let result: LaunchCredentials = crate::DB_RUNTIME.block_on(async {
        control()?
            .post("/internal/tcg/launch", &request)
            .await?
            .json()
            .await
            .map_err(|_| invalid("Invalid TCG launch response"))
    })?;
    if result.ticket == 0
        || result.session_id.len() != 32
        || !result.session_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(invalid("Invalid TCG launch credentials"));
    }
    if selected_stage(game, guid)? != stage
        || !valid_identity(&Identity {
            player_guid: guid,
            stage_guid: stage,
            world_session: request.world_session,
        })
    {
        return Err(invalid(
            "World session changed while launching Card Assault",
        ));
    }
    if let Some(s) = SESSIONS.lock().unwrap().entries.get_mut(&guid) {
        if s.pending
            .as_ref()
            .is_some_and(|p| p.request_id == request.request_id)
        {
            s.pending = None;
        }
    }
    Ok(result)
}

#[derive(Clone)]
struct World {
    game: Arc<GameServer>,
}
async fn authenticate(
    State(token): State<Arc<String>>,
    request: Request,
    next: Next,
) -> std::result::Result<Response, StatusCode> {
    let supplied = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or("");
    if !equal_secret(&token, supplied) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(request).await)
}
async fn validate(
    State(world): State<World>,
    Json(identity): Json<Identity>,
) -> Json<serde_json::Value> {
    let valid = tokio::task::spawn_blocking(move || {
        world
            .game
            .lock_enforcer()
            .read_characters(|_| CharacterLockRequest {
                read_guids: vec![identity.player_guid],
                write_guids: vec![],
                character_consumer: |_, characters, _, _| {
                    characters.get(&identity.player_guid).is_some_and(|c| {
                        match &c.stats.character_type {
                            CharacterType::Player(p) => p
                                .minigame_status
                                .as_ref()
                                .is_some_and(|s| s.group.stage_guid == identity.stage_guid),
                            _ => false,
                        }
                    }) && valid_identity(&identity)
                },
            })
    })
    .await
    .unwrap_or(false);
    Json(serde_json::json!({"valid":valid}))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Redeem {
    player_guid: u64,
    stage_guid: i32,
    world_session: String,
    instance_number: i32,
    archetype_id: i32,
}
async fn redeem(
    Json(r): Json<Redeem>,
) -> std::result::Result<
    Json<crate::database::repositories::card_assault::RedeemCreditResult>,
    StatusCode,
> {
    if r.instance_number <= 0 || !super::redemption::supported(r.archetype_id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let identity = Identity {
        player_guid: r.player_guid,
        stage_guid: r.stage_guid,
        world_session: r.world_session,
    };
    if !valid_identity(&identity) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    tokio::time::timeout(
        Duration::from_secs(20),
        super::redemption::redeem(identity, r.instance_number, r.archetype_id),
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .map(Json)
    .map_err(|_| StatusCode::CONFLICT)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Changed {
    player_guid: u64,
}
async fn changed(Json(r): Json<Changed>) -> StatusCode {
    if r.player_guid == 0 {
        return StatusCode::BAD_REQUEST;
    }
    if SESSIONS
        .lock()
        .unwrap()
        .entries
        .contains_key(&r.player_guid)
    {
        super::inventory_view::changed(r.player_guid);
    }
    StatusCode::NO_CONTENT
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    player_guid: u64,
    stage_guid: i32,
}
async fn progress(Json(r): Json<Progress>) -> StatusCode {
    if r.player_guid == 0 || !matches!(r.stage_guid,4001..=4032|4040..=4059) {
        return StatusCode::BAD_REQUEST;
    }
    if SESSIONS
        .lock()
        .unwrap()
        .entries
        .contains_key(&r.player_guid)
    {
        PROGRESS.lock().unwrap().insert(r.player_guid);
    }
    StatusCode::NO_CONTENT
}
async fn refresh_progress(game: Arc<GameServer>, guid: u64) -> bool {
    let Some(repos) = game.player_repositories() else {
        return false;
    };
    let rows = match tokio::time::timeout(
        Duration::from_secs(5),
        repos.minigame_scores.get_stages_for_player(guid),
    )
    .await
    {
        Ok(Ok(rows)) => rows,
        _ => return false,
    };
    tokio::task::spawn_blocking(move || {
        game.lock_enforcer()
            .read_characters(|_| CharacterLockRequest {
                read_guids: vec![],
                write_guids: vec![guid],
                character_consumer: |_, _, mut chars, _| {
                    if let Some(c) = chars.get_mut(&guid) {
                        if let CharacterType::Player(p) = &mut c.stats.character_type {
                            for row in rows {
                                if row.is_completed
                                    && matches!(row.stage_guid,4001..=4032|4040..=4059)
                                {
                                    p.minigame_stats.complete(row.stage_guid, 0);
                                }
                            }
                        }
                    }
                },
            })
    })
    .await
    .is_ok()
}
async fn reconcile(game: Arc<GameServer>) {
    let mut ticks = 0u64;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        ticks += 1;
        if ticks % 60 == 0 {
            let ids: Vec<_> = SESSIONS.lock().unwrap().entries.keys().copied().collect();
            for guid in ids {
                super::inventory_view::changed(guid);
                PROGRESS.lock().unwrap().insert(guid);
            }
        }
        let batch: Vec<_> = {
            let mut q = CHANGES.lock().unwrap();
            let batch: Vec<_> = q.iter().take(32).copied().collect();
            for id in &batch {
                q.remove(id);
            }
            batch
        };
        let mut jobs = tokio::task::JoinSet::new();
        for guid in batch {
            jobs.spawn(async move {
                if control().is_err()
                    || control()
                        .unwrap()
                        .post(
                            "/internal/tcg/changed",
                            &serde_json::json!({"player_guid":guid}),
                        )
                        .await
                        .is_err()
                {
                    let mut q = CHANGES.lock().unwrap();
                    if q.len() < 4096 {
                        q.insert(guid);
                    }
                }
            });
        }
        while jobs.join_next().await.is_some() {}
        let batch: Vec<_> = {
            let mut q = PROGRESS.lock().unwrap();
            let ids: Vec<_> = q.iter().take(4).copied().collect();
            for id in &ids {
                q.remove(id);
            }
            ids
        };
        for guid in batch {
            let g = game.clone();
            jobs.spawn(async move {
                if !refresh_progress(g, guid).await {
                    PROGRESS.lock().unwrap().insert(guid);
                }
            });
        }
        while jobs.join_next().await.is_some() {}
    }
}
pub async fn serve(game: Arc<GameServer>) -> Result<()> {
    if std::env::var("CWA_CARD_ASSAULT_ENABLED").as_deref() != Ok("1") {
        return Ok(());
    }
    control()?;
    let token = secret("CWA_TCG_WORLD_TOKEN")?;
    if equal_secret(&token, &control()?.token) {
        return Err(invalid("TCG bridge credentials must be distinct"));
    }
    let bind: SocketAddr = std::env::var("CWA_TCG_WORLD_BIND")
        .map_err(|_| invalid("World bridge bind is missing"))?
        .parse()
        .map_err(|_| invalid("Invalid world bridge bind"))?;
    if !bind.ip().is_loopback() || bind.port() == 0 {
        return Err(invalid("World bridge must bind loopback"));
    }
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let state = World { game: game.clone() };
    let private = Router::new()
        .route("/internal/tcg/validate", post(validate))
        .route("/internal/tcg/redeem", post(redeem))
        .route("/internal/tcg/changed", post(changed))
        .route("/internal/tcg/progress", post(progress))
        .layer(middleware::from_fn_with_state(
            Arc::new(token),
            authenticate,
        ));
    let app = Router::new()
        .route(
            "/health",
            get(|| async { Json(serde_json::json!({"ok":true,"service":"cwa-world-tcg-bridge"})) }),
        )
        .merge(private)
        .layer(DefaultBodyLimit::max(4096))
        .with_state(state);
    crate::info!("Card Assault world bridge listening on {}", bind);
    let task = tokio::spawn(reconcile(game));
    let result = axum::serve(listener, app).await;
    task.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn card_assault_bridge_session_generation_and_launch_retry() {
        let mut s = Sessions::default();
        s.begin(2);
        let a = s.launch(2, 4000).unwrap();
        let b = s.launch(2, 4000).unwrap();
        assert_eq!(a.request_id, b.request_id);
        let identity = Identity {
            player_guid: 2,
            stage_guid: 4000,
            world_session: a.world_session,
        };
        assert!(s.valid(&identity));
        let other = Identity {
            player_guid: 3,
            ..identity.clone()
        };
        assert!(!s.valid(&other));
        s.entries.get_mut(&2).unwrap().pending = None;
        let fresh = s.launch(2, 4000).unwrap();
        assert_ne!(fresh.world_session, identity.world_session);
        assert!(!s.valid(&identity));
        s.launch(2, 4001).unwrap();
        assert!(!s.valid(&identity));
        s.begin(2);
        assert!(!s.valid(&identity));
        let current = s.launch(2, 4000).unwrap();
        assert_ne!(current.world_session, identity.world_session);
        s.entries.remove(&2);
        assert!(s.launch(2, 4000).is_err());
    }
    #[test]
    fn card_assault_bridge_only_private_origin_and_exact_secret() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!("http://{address}");
        assert!(private_url(&origin).is_ok());
        for url in [
            format!("http://{}:{}", std::net::Ipv4Addr::UNSPECIFIED, address.port()),
            format!("{origin}/path"),
            format!("http://user@{address}"),
            format!("https://{address}"),
        ] {
            assert!(private_url(&url).is_err());
        }
        let credential = uuid::Uuid::new_v4().simple().to_string();
        assert!(equal_secret(&credential, &credential));
        assert!(!equal_secret(&credential, &uuid::Uuid::new_v4().simple().to_string()));
        assert!(!equal_secret("", ""));
    }
    #[tokio::test]
    async fn card_assault_world_http_requires_exact_service_credential() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let handler_calls = calls.clone();
        let credential = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let app = Router::new()
            .route(
                "/internal/tcg/validate",
                post(move |Json(_): Json<Identity>| {
                    let calls = handler_calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        StatusCode::NO_CONTENT
                    }
                }),
            )
            .layer(middleware::from_fn_with_state(
                Arc::new(credential.clone()),
                authenticate,
            ))
            .layer(DefaultBodyLimit::max(4096));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!(
            "http://{}/internal/tcg/validate",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let world_session = uuid::Uuid::new_v4().simple().to_string();
        let body =
            serde_json::json!({"player_guid":2,"stage_guid":4000,"world_session":world_session});
        for token in [
            String::new(),
            format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()),
            format!("{credential}x"),
        ] {
            let response = client
                .post(&url)
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            client
                .post(&url)
                .bearer_auth(&credential)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let invalid = serde_json::json!({"player_guid":2,"stage_guid":4000,"world_session":world_session,"credits":9000});
        assert_eq!(
            client
                .post(&url)
                .bearer_auth(&credential)
                .json(&invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.abort();
    }
}
