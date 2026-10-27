

use super::*;
use crate::game_server::{
    handlers::{
        character::{Player, PreviousLocation},
        guid::GuidTable,
        lock_enforcer::LockEnforcerSource,
    },
    packets::{Name, Pos},
    CategoryDefinitions, ItemClassDefinitions, ItemGroupDefinitions, PlayerSyncManager,
    SessionValidator,
};
use crate::{
    database::repositories::PlayerRepositories,
    persistence::{ApiClient, PersistenceConfig},
};
use axum::{
    extract::State,
    routing::{get, post, put},
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

include!("redemption_protocol_tests.rs");

#[derive(Default)]
struct Receipts {
    balance: i32,
    claims: BTreeMap<i32, (String, i32)>,
    writes: usize,
    world_claims: BTreeMap<String, (u32, i32)>,
    fail_world_before: bool,
    fail_world_after: bool,
    credit_claims: BTreeMap<i32, (i32, u32)>,
    fail_tcg_before: bool,
    fail_tcg_after: bool,
    fail_credit_write_after: bool,
    credit_writes: Vec<i32>,
}
struct MockApi {
    state: Arc<Mutex<Receipts>>,
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for MockApi {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl MockApi {
    fn new() -> Self {
        let state = Arc::new(Mutex::new(Receipts {
            balance: 1000,
            ..Default::default()
        }));
        let app = Router::new()
            .route("/v1/players/1/daily-games", get(|State(state): State<Arc<Mutex<Receipts>>>| async move {
                let state = state.lock().unwrap();
                let day = (chrono::Utc::now().timestamp() - 28_800).div_euclid(86_400);
                Json(json!({"reset_day": day, "seconds_until_reset": 3600,
                    "claims": state.claims.keys().map(|stage| json!({"stage_guid": stage, "reset_day": day})).collect::<Vec<_>>() }))
            }))
            .route("/v1/players/:guid/credits", put(|State(state): State<Arc<Mutex<Receipts>>>, Json(body): Json<Value>| async move {
                let mut state = state.lock().unwrap();
                let balance = body["credits"].as_i64().unwrap() as i32;
                state.balance = balance;
                state.credit_writes.push(balance);
                if std::mem::take(&mut state.fail_credit_write_after) { return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE); }
                Ok(Json(json!({})))
            }))
            .route("/v1/players/:guid/card-assault/credit-redemptions", post(|State(state): State<Arc<Mutex<Receipts>>>, Json(body): Json<Value>| async move {
                let mut state = state.lock().unwrap();
                if std::mem::take(&mut state.fail_tcg_before) { return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE); }
                let instance = body["instance_number"].as_i64().unwrap() as i32;
                let archetype = body["archetype_id"].as_i64().unwrap() as i32;
                let amount = match archetype {
                    100024016 => 1500, 100024048 => 1000, 100024050 => 500,
                    100024052 => 250, 100024054 => 100, _ => return Err(axum::http::StatusCode::BAD_REQUEST),
                };
                let replayed = state.credit_claims.contains_key(&instance);
                if replayed {
                    assert_eq!(state.credit_claims[&instance], (archetype, amount));
                } else {
                    if body["expected_credits"].as_i64().unwrap() as i32 != state.balance { return Err(axum::http::StatusCode::CONFLICT); }
                    state.balance += amount as i32;
                    state.credit_claims.insert(instance, (archetype, amount));
                }
                if std::mem::take(&mut state.fail_tcg_after) { return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE); }
                Ok(Json(json!({"instance_number":instance,"credits":state.balance,"awarded_credits":amount,"replayed":replayed})))
            }))
            .route("/v1/players/1/daily-games/progress", post(|State(state): State<Arc<Mutex<Receipts>>>, Json(body): Json<Value>| async move {
                let mut state = state.lock().unwrap();
                let stage = body["stage_guid"].as_i64().unwrap() as i32;
                let play_id = body["play_id"].as_str().unwrap().to_owned();
                let requested = body["cumulative_credits"].as_i64().unwrap() as i32;
                let paid = state.claims.get(&stage).map(|(id, paid)| {
                    assert_eq!(id, &play_id, "A play must keep its receipt identity");
                    *paid
                }).unwrap_or(0);
                assert!(requested >= paid);
                state.balance += requested - paid;
                state.claims.insert(stage, (play_id, requested));
                state.writes += 1;
                Json(json!({"credits": state.balance, "awarded_credits": requested}))
            }))
            .route("/v1/players/:guid/world-rewards", post(|State(state): State<Arc<Mutex<Receipts>>>, axum::extract::Path(player): axum::extract::Path<u32>, Json(body): Json<Value>| async move {
                let mut state = state.lock().unwrap();
                if std::mem::take(&mut state.fail_world_before) { return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE); }
                let claim = body["claim_id"].as_str().unwrap().to_owned();
                let amount = body["credits"].as_i64().unwrap() as i32;
                if let Some(previous) = state.world_claims.get(&claim) {
                    if *previous != (player, amount) { return Err(axum::http::StatusCode::CONFLICT); }
                } else {
                    state.world_claims.insert(claim, (player, amount));
                    state.balance += amount;
                }
                if std::mem::take(&mut state.fail_world_after) { return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE); }
                Ok(Json(json!({"credits":state.balance,"awarded_credits":amount})))
            })).with_state(state.clone());
        let (base_url, task) = crate::DB_RUNTIME.block_on(async {
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            (base_url, task)
        });
        Self {
            state,
            base_url,
            task,
        }
    }
}

fn server(api: &MockApi, stage_id: i32) -> GameServer {
    let configs = load_all_minigames(std::path::Path::new("config"))
        .unwrap_or_else(|_| panic!("Current minigame configuration must load"));
    let stage = configs
        .stage_configs()
        .find(|s| s.stage_config.guid() == stage_id)
        .unwrap();
    let group = MinigameMatchmakingGroup {
        stage_guid: stage_id,
        stage_group_guid: stage.stage_group_guid,
        owner_guid: 1,
        creation_time: Instant::now(),
    };
    let status = MinigameStatus {
        group,
        teleported_to_game: true,
        game_created: true,
        game_won: false,
        score_entries: vec![],
        total_score: 0,
        awarded_credits: 0,
        type_data: MinigameTypeData::from_minigame_type(
            stage.stage_config.minigame_type(),
            1,
            group,
        ),
    };
    let api_client = ApiClient::new(&PersistenceConfig {
        base_url: api.base_url.clone(),
        token: uuid::Uuid::new_v4().simple().to_string(),
    })
    .unwrap_or_else(|_| panic!("Mock API client must initialize"));
    let server = GameServer {
        categories: CategoryDefinitions {
            comment: serde::de::IgnoredAny,
            definitions: vec![],
            relations: vec![],
        },
        costs: BTreeMap::new(),
        customizations: BTreeMap::new(),
        customization_item_mappings: BTreeMap::new(),
        default_sabers: BTreeMap::new(),
        items: BTreeMap::new(),
        item_classes: ItemClassDefinitions {
            definitions: BTreeMap::new(),
        },
        item_groups: ItemGroupDefinitions {
            definitions: vec![],
        },
        lock_enforcer_source: LockEnforcerSource::from(
            GuidTable::new(),
            GuidTable::new(),
            GuidTable::new(),
        ),
        minigames: configs,
        mounts: BTreeMap::new(),
        points_of_interest: BTreeMap::new(),
        start_time: Instant::now(),
        zone_templates: BTreeMap::new(),
        player_repositories: Some(PlayerRepositories::new(api_client)),
        player_sync_manager: PlayerSyncManager::new(),
        profile_config: Default::default(),
        session_validator: SessionValidator::new(true),
        marketplace_listings: vec![],
        marketplace_store_categories: vec![],
        marketplace_store_category_groups: vec![],
        marketplace_item_groups_db: vec![],
        marketplace_billboards: vec![],
        pets: BTreeMap::new(),
        house_fixtures: BTreeMap::new(),
    };
    let player = Player {
        pending_world_reward: None,
        pending_tcg_redemption: None,
        first_load: false,
        ready: true,
        name: Name {
            first_name_id: 0,
            middle_name_id: 0,
            last_name_id: 0,
            first_name: "Daily".into(),
            last_name: "Test".into(),
        },
        squad_guid: None,
        member: true,
        credits: 1000,
        hp: 1000,
        max_hp: 1000,
        combat_target: None,
        auto_attacking: false,
        next_attack_ready: Instant::now(),
        shot_counter: 0,
        battle_classes: BTreeMap::new(),
        active_battle_class: 1,
        inventory: BTreeSet::new(),
        customizations: BTreeMap::new(),
        minigame_stats: PlayerMinigameStats::default(),
        minigame_status: Some(status),
        update_previous_location_on_leave: false,
        previous_location: PreviousLocation {
            template_guid: 24,
            pos: Pos::default(),
            rot: Pos::default(),
        },
    };
    let character = Character::from_player(1, Pos::default(), Pos::default(), 200, player, &server);
    server
        .lock_enforcer()
        .write_characters(|characters, minigames| {
            characters.insert(character);
            minigames.write_minigame_data(|games, _| {
                games.insert(SharedMinigameData {
                    guid: group,
                    readiness: MinigameReadiness::Ready(Instant::now()),
                    data: SharedMinigameTypeData::None,
                });
            });
        });
    server
}

fn send(server: &GameServer, stage: i32, command: &str) -> Result<Vec<String>, ProcessPacketError> {
    send_with_credits(server, stage, command).map(|(messages, _)| messages)
}
fn send_with_credits(server: &GameServer, stage: i32, command: &str) -> Result<(Vec<String>, Vec<u32>), ProcessPacketError> {
    let mut wire = vec![0x0f];
    wire.extend_from_slice(&stage.to_le_bytes());
    wire.extend_from_slice(&[0xff; 8]);
    wire.extend_from_slice(&(command.len() as u32 + 1).to_le_bytes());
    wire.extend_from_slice(command.as_bytes());
    wire.push(0);
    let mut cursor = Cursor::new(wire.as_slice());
    let broadcasts = process_minigame_packet(&mut cursor, 1, server)?;
    assert_eq!(cursor.position() as usize, wire.len());
    let mut messages = vec![];
    let mut credits = vec![];
    let credit_header = GamePacket::serialize(&crate::game_server::packets::client_update::UpdateCredits { new_credits: 0 });
    for broadcast in broadcasts {
        let Broadcast::Single(1, packets) = broadcast else {
            panic!("Unexpected recipient");
        };
        for packet in packets {

            let inner = &packet[7..];
            if inner.len() == credit_header.len() && inner[..inner.len()-4] == credit_header[..credit_header.len()-4] {
                assert!(matches!(command, "OnWheelStopMsg" | "OnRewardRequest"), "Credit popup leaked during {command}");
                credits.push(u32::from_le_bytes(inner[inner.len()-4..].try_into().unwrap()));
            }
            if inner.starts_with(&[0x27, 0, 0x0f]) {
                let flash = FlashPayload::deserialize(&mut Cursor::new(&inner[3..])).unwrap();
                assert_eq!(flash.header.stage_guid, stage);
                assert_ne!(flash.header.stage_group_guid, -1);
                messages.push(flash.payload);
            }
        }
    }
    Ok((messages, credits))
}

#[test]
fn daily_credit_notification_waits_for_reward_screen_and_is_sent_once() {
    for stage in [28001, 29001, 30001] {
        let api = MockApi::new();
        let server = server(&api, stage);
        send(&server, stage, "OnConnectMsg").unwrap();
        let reward_command = match stage {
            28001 => {
                send(&server, stage, "OnStartGameMsg\t0").unwrap();
                send(&server, stage, "OnWheelSpinRequestMsg").unwrap();
                "OnWheelStopMsg"
            }
            30001 => {
                send(&server, stage, "OnPickHolocronRequest\t1").unwrap();
                "OnRewardRequest"
            }
            _ => {
                let config = server.minigames().stage_config(19, stage).unwrap();
                let MinigameType::Flash { game_type: FlashMinigameType::DailyTrivia { question_bank, .. }, .. } = config.stage_config.minigame_type() else { panic!(); };
                for _ in 0..5 {
                    let question = send(&server, stage, "OnRequestNewQuestion").unwrap();
                    let ids: Vec<u32> = question[0].split('\t').nth(1).unwrap().split('^').map(|id| id.parse().unwrap()).collect();
                    let correct_id = question_bank.iter().find(|q| q.question_id == ids[0]).unwrap().correct_answer_id;
                    let answer = ids[1..5].iter().position(|id| *id == correct_id).unwrap();
                    send(&server, stage, &format!("OnAnswerPicked\t{answer}")).unwrap();
                }
                "OnRewardRequest"
            }
        };
        check_balance(&server, &api, stage);
        let balance = api.state.lock().unwrap().balance as u32;
        assert!(balance > 1000, "Rewards must already be saved before display");
        assert_eq!(send_with_credits(&server, stage, reward_command).unwrap().1, [balance]);
        if let Ok((_, credits)) = send_with_credits(&server, stage, reward_command) { assert!(credits.is_empty()); }
    }
}
fn check_balance(server: &GameServer, api: &MockApi, stage: i32) {
    let header = MinigameHeader {
        stage_guid: stage,
        sub_op_code: -1,
        stage_group_guid: -1,
    };
    handle_minigame_packet_write(1, server, &header, |status, _, credits, _, _, _| {
        let receipts = api.state.lock().unwrap();
        assert_eq!(*credits as i32, receipts.balance);
        assert_eq!(status.awarded_credits as i32, receipts.claims[&stage].1);
        assert_eq!(status.total_score, receipts.claims[&stage].1);
        Ok(())
    })
    .unwrap();
}

#[test]
fn daily_wheel_wire_session_matches_oxide() {
    let api = MockApi::new();
    let server = server(&api, 28001);
    assert_eq!(
        send(&server, 28001, "OnConnectMsg").unwrap(),
        [
            "OnWheelDataMsg\t0\t0\t\t0\t0",
            "OnWheelUpdateMsg\t0\t1\t0\t0",
            "OnServerReadyMsg"
        ]
    );
    assert!(send(&server, 28001, "OnWheelSpinRequestMsg").is_err());
    assert!(send(&server, 28001, "OnStartGameMsg\t0")
        .unwrap()
        .is_empty());
    assert!(send(&server, 28001, "OnChangeWheelRequestMsg\t0")
        .unwrap()
        .is_empty());
    let spin = send(&server, 28001, "OnWheelSpinRequestMsg").unwrap();
    let reward: i32 = spin[0]
        .strip_prefix("OnSpinInfoMsg\t1\t")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        send(&server, 28001, "OnWheelStopMsg").unwrap(),
        [
            format!("OnRewardInfoMsg\t0\t0\t{reward}\t0\t0\t0"),
            "OnWheelUpdateMsg\t0\t0\t0\t0".into()
        ]
    );
    assert!(send(&server, 28001, "OnWheelSpinRequestMsg").is_err());
    assert!(send(&server, 28001, "FRServer_Pause\ttrue")
        .unwrap()
        .is_empty());
    assert!(send(&server, 28001, "FRServer_Pause\tfalse")
        .unwrap()
        .is_empty());
    assert!(send(&server, 28001, "FRServer_Pause\tinvalid").is_err());
    send(&server, 28001, "FRServer_GameWon\t999999").unwrap();
    assert_eq!(api.state.lock().unwrap().writes, 1);
    check_balance(&server, &api, 28001);
    assert!(send(&server, 28001, "FRServer_RequestStageId").unwrap()[0]
        .starts_with("VOnServerSetStageIdMsg\t"));
}

#[test]
fn daily_trivia_wire_session_completes_all_five_questions() {
    let api = MockApi::new();
    let server = server(&api, 29001);
    let config = server.minigames().stage_config(19, 29001).unwrap();
    let MinigameType::Flash {
        game_type: FlashMinigameType::DailyTrivia { question_bank, .. },
        ..
    } = config.stage_config.minigame_type()
    else {
        panic!();
    };
    assert_eq!(
        send(&server, 29001, "OnConnectMsg").unwrap(),
        ["OnDailyTriviaGameData\t30\t5\t1\t0", "OnServerReadyMsg"]
    );
    send(&server, 29001, "OnStartGameMsg\t0").unwrap();
    assert!(send(&server, 29001, "OnRewardRequest").is_err());
    for index in 1..=5 {
        let messages = send(&server, 29001, "OnRequestNewQuestion").unwrap();
        let fields: Vec<_> = messages[0].split('\t').collect();
        assert_eq!(fields[0], "OnDailyTriviaQuestionData");
        assert_eq!(fields[2], "100");
        assert_eq!(fields[3], index.to_string());
        let ids: Vec<u32> = fields[1].split('^').map(|id| id.parse().unwrap()).collect();
        assert_eq!(ids.len(), 6);
        let question = question_bank
            .iter()
            .find(|q| q.question_id == ids[0])
            .unwrap();
        let correct = ids[1..5]
            .iter()
            .position(|id| *id == question.correct_answer_id)
            .unwrap();
        if index == 1 {
            assert!(send(&server, 29001, "OnAnswerPicked\t4").is_err());
            for _ in 0..2 {
                assert_eq!(
                    send(
                        &server,
                        29001,
                        &format!("OnAnswerPicked\t{}", (correct + 1) % 4)
                    )
                    .unwrap(),
                    ["OnDailyTriviaPickedAnswerWrong\t75"]
                );
            }
        }
        let answer = send(&server, 29001, &format!("OnAnswerPicked\t{correct}")).unwrap();
        assert!(answer[0].starts_with(&format!(
            "OnDailyTriviaPickedAnswerCorrect\t{}\t",
            if index == 1 { 75 } else { 100 }
        )));
        check_balance(&server, &api, 29001);
    }
    let before = api.state.lock().unwrap().balance;
    send(&server, 29001, "OnRewardRequest").unwrap();
    send(&server, 29001, "OnRewardRequest").unwrap();
    assert!(send(&server, 29001, "OnRequestNewQuestion").is_err());
    assert_eq!(api.state.lock().unwrap().balance, before);
    assert!(before >= 1475 && before <= 1630);
}

#[test]
fn daily_holocron_wire_session_and_wrong_stage_rejection() {
    let api = MockApi::new();
    let server = server(&api, 30001);
    let error = send(&server, 29001, "OnConnectMsg").err().unwrap();
    assert!(error.to_string().contains("different minigame"));
    assert_eq!(api.state.lock().unwrap().writes, 0);
    let connect = send(&server, 30001, "OnConnectMsg").unwrap();
    assert_eq!(connect.len(), 7);
    assert_eq!(connect[0], "OnDailyBonusInfo\t50 50 50 50 50 50 50");
    assert_eq!(connect[1], "OnHolocronRewardInfo\t100 150 200 250 300 600");
    for row in &connect[2..6] {
        assert!(row.starts_with("OnCurrentWeekActivityInfo\t0 0 0 0 0 0 0\t"));
    }
    assert_eq!(connect[6], "OnServerReadyMsg");
    assert!(send(&server, 30001, "OnRewardRequest").is_err());
    let selection = send(&server, 30001, "OnPickHolocronRequest\t1").unwrap();
    let fields: Vec<_> = selection[0].split('\t').collect();
    assert_eq!(fields[0], "OnHolocronSideToLandOnMsg");
    let side: usize = fields[1].parse().unwrap();
    let double: i32 = fields[2].parse().unwrap();
    assert!((0..=1).contains(&double));
    let expected = [100, 150, 200, 250, 300, 600][side] * (double + 1);
    assert!(send(&server, 30001, "OnRewardRequest").unwrap().is_empty());
    assert!(send(&server, 30001, "OnPickHolocronRequest\t2").is_err());
    assert_eq!(api.state.lock().unwrap().claims[&30001].1, expected);
    assert_eq!(api.state.lock().unwrap().writes, 1);
    check_balance(&server, &api, 30001);
}

#[test]
fn daily_wheel_alternate_ready_message_and_reconnect_eligibility() {
    let api = MockApi::new();
    let first = server(&api, 28001);
    send(&first, 28001, "OnConnectMsg").unwrap();
    send(&first, 28001, "OnRequestNewQuestion").unwrap();
    send(&first, 28001, "OnWheelSpinRequestMsg").unwrap();
    let second = server(&api, 28001);
    let error = send(&second, 28001, "OnConnectMsg").err().unwrap();
    assert!(error.to_string().contains("already been played today"));
    assert_eq!(api.state.lock().unwrap().writes, 1);
}

#[test]
fn rocket_rescue_keeps_generic_flash_dispatch_with_unspecified_group() {
    let api = MockApi::new();
    let server = server(&api, 12001);
    assert!(send(&server, 12001, "FRServer_RequestStageId").unwrap()[0]
        .starts_with("VOnServerSetStageIdMsg\t"));
    send(&server, 12001, "FRServer_ScoreInfo\t\t0\t0\t123\t0\t0").unwrap();
    let header = MinigameHeader {
        stage_guid: 12001,
        sub_op_code: -1,
        stage_group_guid: -1,
    };
    handle_minigame_packet_write(1, &server, &header, |status, _, _, _, _, _| {
        assert_eq!(status.score_entries.len(), 1);
        assert_eq!(status.score_entries[0].score_count, 123);
        Ok(())
    })
    .unwrap();
    assert_eq!(api.state.lock().unwrap().writes, 0);
}

#[test]
fn halloween_duel_builds_visible_opponent_with_database_gear() {
    use crate::game_server::packets::{
        item::{EquipmentSlot, ItemDefinition, WieldType},
        reference_data::ItemClassDefinition,
    };
    use super::super::saber_duel::SaberDuelGame;

    #[derive(serde::Deserialize)]
    struct Catalog {
        items: Vec<ItemDefinition>,
        item_class: ItemClassDefinition,
    }

    let catalog: Catalog = serde_json::from_str(include_str!(
        "../../../tests/data/halloween_duel_gear.json"
    )).unwrap();
    let api = MockApi::new();
    let mut server = server(&api, 32015);
    server.items = catalog.items.into_iter().map(|item| (item.guid, item)).collect();
    server.item_classes.definitions.insert(catalog.item_class.guid, catalog.item_class);
    let stage = server.minigames().stage_config(123, 32015).unwrap();
    let MinigameType::SaberDuel { config } = stage.stage_config.minigame_type() else {
        panic!("Halloween stage must use SaberDuel");
    };
    let group = MinigameMatchmakingGroup {
        stage_guid: 32015, stage_group_guid: 123, owner_guid: 1, creation_time: Instant::now(),
    };
    let game = SaberDuelGame::new(*config.clone(), 1, None, group, None);
    let characters = game.characters(214, &server).unwrap();
    assert_eq!(characters.len(), 1);
    let opponent = &characters[0];
    assert_eq!(opponent.stats.wield_type(), WieldType::SingleSaber);
    let CharacterType::AmbientNpc(npc) = &opponent.stats.character_type else { panic!(); };
    assert_eq!(npc.base_npc.model_id, 2567);
    assert!(npc.base_npc.visible);
    assert_eq!(npc.base_npc.npc_type, 2);
    let hilt = npc.base_npc.attachments.iter().find(|a| a.slot == EquipmentSlot::PrimaryWeapon)
        .expect("Database hilt must become an opponent attachment");
    assert_eq!(hilt.model_name, "Wield_LightsaberHiltStandard_Dooku.adr");
    let blade = npc.base_npc.attachments.iter().find(|a| a.slot == EquipmentSlot::PrimarySaberShape)
        .expect("Database blade must become an opponent attachment");
    assert_eq!(blade.model_name, "Wield_LightsaberBlade_FX_Basic_Spiral.adr");
    assert_eq!(blade.tint, 23, "Preserve the Halloween orange blade");
    assert!(!opponent.stats.add_packets(false, &Default::default(), server.items(), &Default::default()).is_empty());
}

fn test_orb(server: &GameServer, amount: u32) -> u64 {
    use crate::database::repositories::npcs::AmbientNpcPlacementRow;
    let rows: Vec<AmbientNpcPlacementRow> = serde_json::from_str(include_str!("../../../tests/data/lifeday_orbs.json")).unwrap();
    let row = rows.iter().find(|row| serde_json::from_str::<Value>(&row.behavior_json).unwrap()["orb_credits"] == amount).unwrap();
    let mut template = super::super::ambient_npc::build_template(row).unwrap();
    template.pos = Pos::default();
    template.synchronize_with = None;
    let mut orb = template.to_character(200, &Default::default());
    orb.stats.is_spawned = true;
    let guid = template.guid(200);
    server.lock_enforcer().write_characters(|characters, _| { characters.insert(orb); });
    guid
}

fn edit_player<T>(server: &GameServer, sender: u32, edit: impl FnOnce(&mut Player) -> T) -> T {
    server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids: vec![], write_guids: vec![player_guid(sender)],
        character_consumer: |_, _, mut characters, _| {
            let CharacterType::Player(player) = &mut characters.get_mut(&player_guid(sender)).unwrap().stats.character_type else { panic!(); };
            edit(player)
        },
    })
}

#[test]
fn orb_two_collectors_and_repeat_clicks_pay_only_one_reward() {
    for amount in [25,100] {
        let api = MockApi::new();
        let server = server(&api,28001);
        let player2 = edit_player(&server,1,|player|player.clone());
        let character = Character::from_player(2,Pos::default(),Pos::default(),200,player2,&server);
        server.lock_enforcer().write_characters(|characters,_| { characters.insert(character); });
        let orb = test_orb(&server,amount);
        std::thread::scope(|threads| {
            for player in [1,2] {
                let server = &server;
                threads.spawn(move || { super::super::zone::interact_with_character(player,orb,server).unwrap(); });
            }
        });
        for _ in 0..3 { super::super::zone::interact_with_character(1,orb,&server).unwrap(); }
        let mut balances = [edit_player(&server,1,|p|p.credits),edit_player(&server,2,|p|p.credits)];
        balances.sort();
        assert_eq!(balances,[1000,1000+amount]);
        let state = api.state.lock().unwrap();
        assert_eq!(state.world_claims.len(),1);
        assert_eq!(state.balance,1000+amount as i32);
    }
}

#[test]
fn orb_retry_after_api_failure_preserves_purchases_and_pays_once() {
    for commit_before_error in [false,true] {
        let api = MockApi::new();
        let server = server(&api,28001);
        let orb = test_orb(&server,25);
        {
            let mut state = api.state.lock().unwrap();
            state.fail_world_before = !commit_before_error;
            state.fail_world_after = commit_before_error;
        }
        let broadcasts = super::super::zone::interact_with_character(1,orb,&server).unwrap();
        assert!(broadcasts.iter().all(|b|matches!(b,Broadcast::Multi(_, _))),"Failed claim must not announce credits");
        edit_player(&server,1,|p| {
            assert_eq!(p.credits,1000);
            assert!(p.pending_world_reward.is_some());
            p.credits -= 100;
        });
        assert!(super::super::zone::interact_with_character(1,orb,&server).unwrap().is_empty());
        persist_player_credits(1,&server);
        assert_eq!(edit_player(&server,1,|p|p.credits),925);
        assert_eq!(api.state.lock().unwrap().balance,925);
        assert_eq!(api.state.lock().unwrap().world_claims.len(),1);
        assert_eq!(super::super::world_reward::retry_online(&server).len(),1);
        assert!(super::super::world_reward::retry_online(&server).is_empty());
        assert!(edit_player(&server,1,|p|p.pending_world_reward.is_none()));
    }
}

#[test]
fn orb_collection_rejects_other_zones_and_out_of_range_requests() {
    let api = MockApi::new();
    let server = server(&api,28001);
    let orb = test_orb(&server,25);
    server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids:vec![],write_guids:vec![player_guid(1)],
        character_consumer:|_,_,mut chars,_| { chars.get_mut(&player_guid(1)).unwrap().stats.pos.x=1000.0; },
    });
    assert!(super::super::world_reward::try_collect(1,orb,&server).unwrap().is_none());
    assert_eq!(api.state.lock().unwrap().world_claims.len(),0);
    server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids:vec![],write_guids:vec![player_guid(1)],
        character_consumer:|_,_,mut chars,_| { chars.get_mut(&player_guid(1)).unwrap().stats.instance_guid=201; },
    });
    assert!(super::super::world_reward::try_collect(1,orb,&server).unwrap().unwrap().is_empty());
    assert_eq!(api.state.lock().unwrap().world_claims.len(),0);
}
