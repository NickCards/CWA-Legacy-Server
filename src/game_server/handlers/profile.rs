use std::io::Cursor;

use packet_serialize::DeserializePacket;

use std::time::{SystemTime, UNIX_EPOCH};

use crate::game_server::{
    handlers::{uchat_handler::ONLINE_PLAYERS, unique_guid::player_guid},
    packets::{
        minigame_leaderboard::{GameTopScoreEntry, SocialPacketGameTopScores},
        profile_info::SocialPacketProfileInfo,
    },
    profile_config::LikeType,
    wrap_in_tunneled_client, Broadcast, GameServer, ProcessPacketError,
};
use crate::{debug, info};

pub struct ProfileRequest {
    pub sub_type: u16,
    pub target: u32,
}

impl DeserializePacket for ProfileRequest {
    fn deserialize(
        cursor: &mut Cursor<&[u8]>,
    ) -> Result<Self, packet_serialize::DeserializePacketError> {
        let sub_type = u16::deserialize(cursor)?;
        let target = u32::deserialize(cursor)?;
        Ok(Self { sub_type, target })
    }
}

pub fn process_profile_packet(
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let request = ProfileRequest::deserialize(cursor)?;

    debug!(
        "[PROFILE]  ProfileRequest from {} (sub_type={}, target={})",
        sender, request.sub_type, request.target
    );

    if request.target == 0xFFFF_FFFF || request.target == 0 {
        debug!(
            "[PROFILE] target={:#x} is a sentinel - ignoring",
            request.target
        );
        return Ok(Vec::new());
    }

    match request.sub_type {
        3 => handle_update_like(sender, request.target, game_server),

        5 => handle_view_profile(sender, request.target, game_server),

        7 => handle_top_scores_request(sender, request.target, game_server),

        other => {
            debug!(
                "[PROFILE]  unhandled sub_type={} (target={}) - ignoring",
                other, request.target
            );
            Ok(Vec::new())
        }
    }
}

fn handle_update_like(
    sender: u32,
    like_id: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let kind = match game_server.profile_config().lookup_like_type(like_id) {
        Some(k) => k,
        None => {
            debug!(
                "[PROFILE] sub_type=3 like_id={} not found in profile_config - \
                 not a Hero/Quote/Hobby; ignoring",
                like_id
            );
            return Ok(Vec::new());
        }
    };

    let player_repos = match game_server.player_repositories() {
        Some(p) => p,
        None => {
            debug!(
                "[PROFILE] sub_type=3 ignored: no DB connection (kind={} like_id={})",
                kind.type_name(),
                like_id
            );
            return Ok(Vec::new());
        }
    };

    let (hero, quote, hobby) = match kind {
        LikeType::Hero => (Some(like_id), None, None),
        LikeType::Quote => (None, Some(like_id), None),
        LikeType::Hobby => (None, None, Some(like_id)),
    };

    let rt = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
        .expect("create tokio runtime for profile save");
    match rt.block_on(player_repos.social_profile.upsert_selections(
        sender as u64,
        hero,
        quote,
        hobby,
    )) {
        Ok(()) => {
            debug!(
                "[PROFILE]  Saved {} selection like_id={} for player_guid={}",
                kind.type_name(),
                like_id,
                sender
            );
        }
        Err(e) => {
            debug!(
                "[PROFILE]  DB upsert failed for player_guid={} kind={} like_id={}: {}",
                sender,
                kind.type_name(),
                like_id,
                e
            );
        }
    }

    Ok(Vec::new())
}

fn handle_top_scores_request(
    sender: u32,
    stage_guid: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    const TOP_N: i32 = 50;

    let entries = if let Some(player_repos) = game_server.player_repositories() {
        match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
            Ok(rt) => {
                match rt.block_on(
                    player_repos
                        .minigame_scores
                        .get_top_scores(stage_guid as i32, TOP_N),
                ) {
                    Ok(rows) => rows
                        .into_iter()
                        .map(|r| GameTopScoreEntry {
                            player_guid: r.player_guid,
                            player_name: r.player_name,

                            stage_guid,
                            score: r.high_score.max(0) as u32,
                            time: r.achieved_date.max(0) as u32,

                            times_played: 0,
                            rank: r.rank_position.max(0) as u32,
                        })
                        .collect::<Vec<_>>(),
                    Err(e) => {
                        debug!(
                            "[MINIGAME-LEADERBOARD]  DB error loading top scores for stage_guid={}: {}",
                            stage_guid, e
                        );
                        Vec::new()
                    }
                }
            }
            Err(e) => {
                debug!(
                    "[MINIGAME-LEADERBOARD]  runtime create failed: {} - sending empty leaderboard",
                    e
                );
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    let packet = SocialPacketGameTopScores {
        stage_guid,
        entries,
    };
    let raw = packet.serialize_raw();
    let wrapped = wrap_in_tunneled_client(&raw);

    debug!(
        "[MINIGAME-LEADERBOARD]  Sent SocialPacketGameTopScores ({} raw, {} wrapped) for stage_guid={} from sender={} (entries={})",
        raw.len(),
        wrapped.len(),
        stage_guid,
        sender,
        packet.entries.len(),
    );
    let hex_preview: Vec<String> = raw.iter().take(48).map(|b| format!("{:02x}", b)).collect();
    debug!(
        "[MINIGAME-LEADERBOARD]  raw hex (first 48): [{}]",
        hex_preview.join(" ")
    );

    Ok(vec![Broadcast::Single(sender, vec![wrapped])])
}

pub fn build_social_profile_info_packet(owner: u32, game_server: &GameServer) -> Vec<u8> {
    let player_name = game_server
        .lock_enforcer()
        .write_characters(|characters, _| {
            use crate::game_server::handlers::guid::GuidTableIndexer;
            characters
                .get(player_guid(owner))
                .map(|c| {
                    c.read()
                        .stats
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("Player_{}", owner))
                })
                .unwrap_or_else(|| format!("Player_{}", owner))
        });

    let is_online = ONLINE_PLAYERS.is_online(owner as u64);

    let last_login = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut packet = SocialPacketProfileInfo::new_empty(
        owner as u64,
        player_name.clone(),
        is_online,
        last_login,
    );

    let mut social_profile_summary = "(no row)".to_string();
    let mut gear_summary = "(no DB)".to_string();
    if let Some(player_repos) = game_server.player_repositories() {
        match tokio::runtime::Handle::try_current() {
            Ok(_) => {
                debug!("[PROFILE]  called from within a tokio runtime - skipping DB load");
            }
            Err(_) => {
                let rt =
                    Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
                        .expect("create tokio runtime for profile DB load");

                match rt.block_on(player_repos.social_profile.get_by_player_guid(owner as u64)) {
                    Ok(Some(row)) => {
                        social_profile_summary = format!(
                            "hero={:?} quote={:?} hobby={:?}",
                            row.selected_hero_id, row.selected_quote_id, row.selected_hobby_id
                        );
                        if let Some(id) = row.selected_hero_id {
                            packet.add_like(id);
                        }
                        if let Some(id) = row.selected_quote_id {
                            packet.add_like(id);
                        }
                        if let Some(id) = row.selected_hobby_id {
                            packet.add_like(id);
                        }
                    }
                    Ok(None) => {
                        social_profile_summary = "(row not found)".to_string();
                    }
                    Err(e) => {
                        social_profile_summary = format!("(db error: {})", e);
                    }
                }

                gear_summary = match rt.block_on(player_repos.player.get_by_guid(owner as u64)) {
                    Ok(Some(player_row)) => {
                        let battle_class_id = player_row.active_battle_class;
                        match rt.block_on(
                            player_repos
                                .battle_class_items
                                .get_by_player_and_class(owner as u64, battle_class_id),
                        ) {
                            Ok(items) => {
                                for item in &items {
                                    packet.add_gear(item.equipment_slot as u32, item.item_guid);
                                }
                                format!("battle_class={} items={}", battle_class_id, items.len())
                            }
                            Err(e) => {
                                format!("battle_class={} (gear db error: {})", battle_class_id, e)
                            }
                        }
                    }
                    Ok(None) => "(player row not found)".to_string(),
                    Err(e) => format!("(player db error: {})", e),
                };
            }
        }
    } else {
        social_profile_summary = "(no DB)".to_string();
    }

    let raw = packet.serialize_raw();
    let wrapped = wrap_in_tunneled_client(&raw);

    debug!(
        "[PROFILE]  Built SocialPacketProfileInfo ({} raw, {} wrapped) for owner={} name='{}' is_online={} last_login={} social={} gear={}",
        raw.len(),
        wrapped.len(),
        owner,
        player_name,
        is_online,
        last_login,
        social_profile_summary,
        gear_summary,
    );

    wrapped
}

fn handle_view_profile(
    sender: u32,
    owner: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let wrapped = build_social_profile_info_packet(owner, game_server);
    Ok(vec![Broadcast::Single(sender, vec![wrapped])])
}
