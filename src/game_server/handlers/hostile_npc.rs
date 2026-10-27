

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use rand::{thread_rng, Rng};

use crate::game_server::{
    packets::{
        client_update::Health,
        item::{Attachment, BaseAttachmentGroup, EquipmentSlot, WieldType},
        player_update::{
            AddNpc, HitPointModification, Hostility, Icon, NpcRelevance, PlayCompositeEffect,
            QueueAnimation, RemoveGracefully, RemoveStandard, SeekTarget, SetAnimation,
            SingleNpcRelevance,
        },
        tunnel::TunneledPacket,
        update_position::UpdatePlayerPosition,
        GamePacket, Pos, Target,
    },
    Broadcast, GameServer,
};
use crate::{
    database::repositories::{NpcSpawnPointRow, NpcTemplateRow},
    info,
};

use super::{
    character::{
        Character, CharacterCategory, CharacterStats, CharacterType, Chunk, NpcTemplate,
        RemovalMode,
    },
    distance3_pos,
    guid::{Guid, GuidTableIndexer},
    lock_enforcer::{CharacterLockRequest, CharacterWriteGuard},
    unique_guid::{npc_guid, player_guid, HOSTILE_NPC_DISCRIMINANT, PROJECTILE_DISCRIMINANT},
    zone::ZoneInstance,
};

const DEATH_REMOVAL_DELAY_MILLIS: u32 = 2000;
const DEATH_FADE_MILLIS: u32 = 1000;

const PROJECTILE_SPAWN_HEIGHT: f32 = 1.45;
const PROJECTILE_SPAWN_FORWARD: f32 = 1.2;

const COMBAT_STANCE_ANIMATION_ID: i32 = 1301;

const PROJECTILE_IMPACT_FADE_MILLIS: u32 = 50;

const ARRIVE_EPSILON: f32 = 0.5;

#[derive(Clone)]
pub struct HostileNpcParams {
    pub template_guid: u32,
    pub display_name: String,
    pub max_health: i32,
    pub attack_damage_min: i32,
    pub attack_damage_max: i32,
    pub aggro_radius: f32,
    pub attack_range: f32,
    pub leash_radius: f32,
    pub attack_cooldown: Duration,
    pub move_speed: f32,
    pub respawn_delay: Duration,
    pub model_id: u32,
    pub texture_alias: String,
    pub weapon_adr: String,
    pub projectile_model_id: u32,
    pub projectile_effect_id: u32,
    pub projectile_speed: f32,
    pub projectile_scale: f32,
    pub projectile_hit_effect_id: u32,
    pub attack_animation_id: i32,
    pub muzzle_flash_effect_id: u32,
}

#[derive(Clone)]
pub struct PendingShot {
    pub target: u32,
    pub damage: i32,
    pub impact_at: Instant,
    pub projectile_guid: u64,
}

#[derive(Clone)]
pub enum HostileNpcAiState {

    Idle,

    Combat { target: u32 },

    Returning,

    Dead { died_at: Instant },
}

#[derive(Clone)]
pub struct HostileNpc {
    pub params: HostileNpcParams,
    pub spawn_pos: Pos,
    pub spawn_rot: Pos,
    pub hp: i32,
    pub state: HostileNpcAiState,
    pub next_attack_ready: Instant,
    pub pending_shots: Vec<PendingShot>,
    pub shot_counter: u16,
    pub last_tick: Option<Instant>,

    pub in_combat_stance: bool,
}

fn wield_type_from_u32(raw: u32) -> WieldType {
    match raw {
        1 => WieldType::SingleSaber,
        2 => WieldType::StaffSaber,
        3 => WieldType::ReverseSingleSaber,
        4 => WieldType::DualSaber,
        5 => WieldType::SinglePistol,
        6 => WieldType::Rifle,
        7 => WieldType::SniperRifle,
        8 => WieldType::RocketLauncher,
        9 => WieldType::FlameThrower,
        10 => WieldType::DualPistol,
        11 => WieldType::Staff,
        12 => WieldType::Misc,
        13 => WieldType::Bow,
        14 => WieldType::Sparklers,
        _ => WieldType::None,
    }
}

pub fn build_hostile_npc_template(
    index: u16,
    template_row: &NpcTemplateRow,
    spawn_row: &NpcSpawnPointRow,
) -> NpcTemplate {
    let pos = Pos {
        x: spawn_row.pos_x,
        y: spawn_row.pos_y,
        z: spawn_row.pos_z,
        w: spawn_row.pos_w,
    };
    let rot = Pos {
        x: spawn_row.rot_x,
        y: spawn_row.rot_y,
        z: spawn_row.rot_z,
        w: spawn_row.rot_w,
    };

    let hostile_npc = HostileNpc {
        params: HostileNpcParams {
            template_guid: template_row.guid,
            display_name: template_row.display_name.clone(),
            max_health: template_row.max_health as i32,
            attack_damage_min: template_row.attack_damage_min as i32,
            attack_damage_max: template_row.attack_damage_max as i32,
            aggro_radius: template_row.aggro_radius,
            attack_range: template_row.attack_range,
            leash_radius: template_row.leash_radius,
            attack_cooldown: Duration::from_millis(template_row.attack_cooldown_millis as u64),
            move_speed: template_row.move_speed,
            respawn_delay: Duration::from_secs(template_row.respawn_seconds as u64),
            model_id: template_row.model_id,
            texture_alias: template_row.texture_alias.clone(),
            weapon_adr: template_row.weapon_adr.clone(),
            projectile_model_id: template_row.projectile_model_id,
            projectile_effect_id: template_row.projectile_effect_id,
            projectile_speed: template_row.projectile_speed,
            projectile_scale: template_row.projectile_scale,
            projectile_hit_effect_id: template_row.projectile_hit_effect_id,
            attack_animation_id: template_row.attack_animation_id,
            muzzle_flash_effect_id: template_row.muzzle_flash_effect_id,
        },
        spawn_pos: pos,
        spawn_rot: rot,
        hp: template_row.max_health as i32,
        state: HostileNpcAiState::Idle,
        next_attack_ready: Instant::now(),
        pending_shots: Vec::new(),
        shot_counter: 0,
        last_tick: None,
        in_combat_stance: false,
    };

    NpcTemplate {
        key: None,
        discriminant: HOSTILE_NPC_DISCRIMINANT,
        index,
        pos,
        rot,
        scale: template_row.scale,
        animation_id: 0,
        character_type: CharacterType::HostileNpc(Box::new(hostile_npc)),
        mount_id: None,
        cursor: None,
        interact_radius: 0.0,
        auto_interact_radius: 0.0,
        move_to_interact_offset: 0.0,
        wield_type: wield_type_from_u32(template_row.wield_type),
        tickable_procedures: std::collections::HashMap::new(),
        first_possible_procedures: Vec::new(),
        synchronize_with: None,
        is_spawned: true,
    }
}

impl HostileNpc {
    pub fn is_dead(&self) -> bool {
        matches!(self.state, HostileNpcAiState::Dead { .. })
    }

    pub fn add_packets(
        &self,
        character: &CharacterStats,
        override_is_spawned: bool,
    ) -> Vec<Vec<u8>> {
        if (!character.is_spawned || self.is_dead()) && !override_is_spawned {
            return Vec::new();
        }

        let attachments = if self.params.weapon_adr.is_empty() {
            vec![]
        } else {
            vec![Attachment {
                model_name: self.params.weapon_adr.clone(),
                texture_alias: "".to_string(),
                tint_alias: "".to_string(),
                tint: 0,
                composite_effect: 0,
                slot: EquipmentSlot::PrimaryWeapon,
            }]
        };

        let add_npc = AddNpc {
            guid: Guid::guid(character),
            name_id: 0,
            model_id: self.params.model_id,
            unknown3: false,
            chat_text_color: Character::DEFAULT_CHAT_TEXT_COLOR,
            chat_bubble_color: Character::DEFAULT_CHAT_BUBBLE_COLOR,
            chat_scale: 1,
            scale: character.scale,
            pos: character.pos,
            rot: character.rot,
            spawn_animation_id: 1,
            attachments: attachments.clone(),
            hostility: Hostility::Hostile,
            unknown10: 1,
            texture_alias: self.params.texture_alias.clone(),
            tint_name: "".to_string(),
            tint_id: 0,
            unknown11: true,
            offset_y: 0.0,
            composite_effect: 0,
            wield_type: character.wield_type(),
            name_override: self.params.display_name.clone(),
            hide_name: false,
            name_offset_x: 0.0,
            name_offset_y: 0.0,
            name_offset_z: 0.0,
            terrain_object_id: 0,
            enable_attachments: !attachments.is_empty(),
            speed: self.params.move_speed,
            unknown21: false,
            interactable_size_pct: 100,
            unknown23: -1,
            unknown24: -1,
            looping_animation_id: character.animation_id,
            unknown26: false,
            disable_gravity: false,
            sub_title_id: 0,
            one_shot_animation_id: -1,
            temporary_appearance: 0,
            effects: vec![],
            disable_interact_popup: true,
            unknown33: 0,
            unknown34: false,
            show_health: true,
            hide_despawn_fade: false,
            enable_tilt: false,
            base_attachment_group: BaseAttachmentGroup {
                unknown1: 0,
                unknown2: "".to_string(),
                unknown3: "".to_string(),
                unknown4: 0,
                unknown5: "".to_string(),
            },
            tilt: Pos {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 0.0,
            },
            unknown40: 0,
            bounce_area_id: -1,
            image_set_id: 0,
            collision: true,
            rider_guid: 0,
            npc_type: 2,
            interact_popup_radius: 0.0,
            target: Target::default(),
            variables: vec![],
            rail_id: 0,
            rail_elapsed_seconds: 0.0,
            rail_offset: Pos {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 0.0,
            },
            unknown54: 0,
            rail_unknown1: 0.0,
            rail_unknown2: 0.0,
            rail_unknown3: 0.0,
            pet_customization_model_name1: "".to_string(),
            pet_customization_model_name2: "".to_string(),
            pet_customization_model_name3: "".to_string(),
            override_terrain_model: false,
            hover_glow: 0,
            hover_description: 0,
            fly_over_effect: 0,
            unknown65: 0,
            unknown66: 0,
            unknown67: 0,
            disable_move_to_interact: true,
            unknown69: 0.0,
            unknown70: 0.0,
            unknown71: 0,
            icon_id: Icon::None,
        };

        vec![
            GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: add_npc,
            }),
            GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: NpcRelevance {
                    new_states: vec![SingleNpcRelevance {
                        guid: Guid::guid(character),
                        cursor: None,
                        unknown1: false,
                    }],
                },
            }),
        ]
    }
}

pub fn kill_hostile_npc(npc_character: &mut CharacterWriteGuard, now: Instant) -> Vec<Vec<u8>> {
    let CharacterType::HostileNpc(ref mut hostile) = npc_character.stats.character_type else {
        return Vec::new();
    };
    if hostile.is_dead() {
        return Vec::new();
    }

    hostile.hp = 0;
    hostile.state = HostileNpcAiState::Dead { died_at: now };
    hostile.pending_shots.clear();
    hostile.in_combat_stance = false;
    npc_character.stats.is_spawned = false;

    npc_character.stats.remove_packets(RemovalMode::Graceful {
        enable_death_animation: true,
        removal_delay_millis: DEATH_REMOVAL_DELAY_MILLIS,
        removal_effect_delay_millis: 0,
        removal_composite_effect_id: 0,
        fade_duration_millis: DEATH_FADE_MILLIS,
    })
}

pub fn tick_hostile_npcs(game_server: &GameServer, now: Instant) -> Vec<Broadcast> {
    game_server
        .lock_enforcer()
        .read_characters(|characters_table_read_handle| {
            let range = (
                CharacterCategory::NpcHostile,
                u64::MIN,
                Character::MIN_CHUNK,
            )
                ..=(
                    CharacterCategory::NpcHostile,
                    u64::MAX,
                    Character::MAX_CHUNK,
                );
            let chunks: Vec<(u64, Chunk)> = {
                let mut chunks: Vec<(u64, Chunk)> = characters_table_read_handle
                    .indices1_by_range(range)
                    .map(|(_, instance_guid, chunk)| (instance_guid, chunk))
                    .collect();
                chunks.sort_unstable();
                chunks.dedup();
                chunks
            };

            let mut npcs_with_players: Vec<(u64, Vec<u32>)> = Vec::new();
            let mut write_guids: Vec<u64> = Vec::new();
            for (instance_guid, chunk) in chunks {
                let nearby_players = ZoneInstance::all_players_nearby(
                    chunk,
                    instance_guid,
                    characters_table_read_handle,
                );
                for npc_guid_value in characters_table_read_handle.keys_by_index1((
                    CharacterCategory::NpcHostile,
                    instance_guid,
                    chunk,
                )) {
                    write_guids.push(npc_guid_value);
                    npcs_with_players.push((npc_guid_value, nearby_players.clone()));
                }
                write_guids.extend(nearby_players.iter().map(|guid| player_guid(*guid)));
            }
            write_guids.sort_unstable();
            write_guids.dedup();

            CharacterLockRequest {
                read_guids: Vec::new(),
                write_guids,
                character_consumer: move |_, _, mut characters_write, _| {
                    let mut broadcasts = Vec::new();
                    for (npc_guid_value, nearby_players) in &npcs_with_players {
                        broadcasts.append(&mut tick_one_hostile_npc(
                            *npc_guid_value,
                            nearby_players,
                            &mut characters_write,
                            now,
                        ));
                    }

                    broadcasts.append(&mut super::combat::tick_player_auto_attacks(
                        &npcs_with_players,
                        &mut characters_write,
                        now,
                    ));
                    broadcasts
                },
            }
        })
}

fn tick_one_hostile_npc(
    npc_guid_value: u64,
    nearby_players: &[u32],
    characters_write: &mut BTreeMap<u64, CharacterWriteGuard>,
    now: Instant,
) -> Vec<Broadcast> {

    let (mut hostile, mut npc_pos, npc_rot, instance_guid, npc_scale) = {
        let Some(npc_character) = characters_write.get(&npc_guid_value) else {
            return Vec::new();
        };
        let CharacterType::HostileNpc(ref hostile) = npc_character.stats.character_type else {
            return Vec::new();
        };
        (
            (**hostile).clone(),
            npc_character.stats.pos,
            npc_character.stats.rot,
            npc_character.stats.instance_guid,
            npc_character.stats.scale,
        )
    };

    let delta_seconds = hostile
        .last_tick
        .map(|last| now.duration_since(last).as_secs_f32().min(1.0))
        .unwrap_or(0.0);
    hostile.last_tick = Some(now);

    let mut packets_for_all: Vec<Vec<u8>> = Vec::new();
    let mut broadcasts: Vec<Broadcast> = Vec::new();

    let (landed, still_flying): (Vec<PendingShot>, Vec<PendingShot>) = hostile
        .pending_shots
        .drain(..)
        .partition(|shot| shot.impact_at <= now);
    hostile.pending_shots = still_flying;

    for shot in landed {

        packets_for_all.push(GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: RemoveStandard {
                guid: shot.projectile_guid,
            },
        }));

        let target_guid = player_guid(shot.target);
        if let Some(target_character) = characters_write.get_mut(&target_guid) {
            if target_character.stats.instance_guid == instance_guid {
                if let CharacterType::Player(ref mut player) =
                    target_character.stats.character_type
                {
                    player.hp = (player.hp - shot.damage).max(0);
                    packets_for_all.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: HitPointModification {
                            attacker_guid: npc_guid_value,
                            receiver_guid: target_guid,
                            show_hp_delta: true,
                            max_hp: player.max_hp,
                            new_hp: player.hp,
                            hp_delta: -shot.damage,
                            critical: false,
                        },
                    }));

                    broadcasts.push(Broadcast::Single(
                        shot.target,
                        vec![GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: Health {
                                current: player.hp.max(0) as u32,
                                max: player.max_hp.max(0) as u32,
                            },
                        })],
                    ));
                }
            }
        }
    }

    let mut new_rot = npc_rot;
    match hostile.state {
        HostileNpcAiState::Dead { died_at } => {
            if now.duration_since(died_at) >= hostile.params.respawn_delay {
                hostile.hp = hostile.params.max_health;
                hostile.state = HostileNpcAiState::Idle;
                npc_pos = hostile.spawn_pos;
                new_rot = hostile.spawn_rot;

                if let Some(npc_character) = characters_write.get_mut(&npc_guid_value) {
                    npc_character.stats.pos = npc_pos;
                    npc_character.stats.rot = new_rot;
                    npc_character.stats.is_spawned = true;
                    npc_character.stats.character_type =
                        CharacterType::HostileNpc(Box::new(hostile));
                    packets_for_all.extend(match &npc_character.stats.character_type {
                        CharacterType::HostileNpc(h) => {
                            h.add_packets(&npc_character.stats, false)
                        }
                        _ => Vec::new(),
                    });
                }
                if !packets_for_all.is_empty() {
                    broadcasts.push(Broadcast::Multi(nearby_players.to_vec(), packets_for_all));
                }
                return broadcasts;
            }
        }
        _ => {

            let mut nearest: Option<(u32, Pos, f32)> = None;
            for player in nearby_players {
                let Some(player_character) = characters_write.get(&player_guid(*player)) else {
                    continue;
                };
                if player_character.stats.instance_guid != instance_guid {
                    continue;
                }
                let CharacterType::Player(ref player_data) =
                    player_character.stats.character_type
                else {
                    continue;
                };
                if !player_data.ready {
                    continue;
                }
                let distance = distance3_pos(npc_pos, player_character.stats.pos);
                if distance <= hostile.params.aggro_radius
                    && nearest.map(|(_, _, d)| distance < d).unwrap_or(true)
                {
                    nearest = Some((*player, player_character.stats.pos, distance));
                }
            }

            let distance_from_spawn = distance3_pos(npc_pos, hostile.spawn_pos);
            let leashed = distance_from_spawn > hostile.params.leash_radius;
            if leashed {
                hostile.state = HostileNpcAiState::Returning;
            }

            let is_returning = matches!(hostile.state, HostileNpcAiState::Returning);
            let mut moved = false;
            match nearest {
                Some((target, target_pos, distance)) if !is_returning => {
                    hostile.state = HostileNpcAiState::Combat { target };
                    new_rot = facing(npc_pos, target_pos);

                    if distance <= hostile.params.attack_range {

                        if !hostile.in_combat_stance {
                            hostile.in_combat_stance = true;
                            packets_for_all.push(stance_packet(npc_guid_value, true));
                        }
                        moved = true;
                        if now >= hostile.next_attack_ready {
                            packets_for_all.extend(fire_at_player(
                                &mut hostile,
                                npc_guid_value,
                                npc_pos,
                                npc_scale,
                                new_rot,
                                target,
                                target_pos,
                                instance_guid,
                                now,
                            ));
                        }
                    } else {

                        if hostile.in_combat_stance {
                            hostile.in_combat_stance = false;
                            packets_for_all.push(stance_packet(npc_guid_value, false));
                        }
                        let step = (hostile.params.move_speed * delta_seconds)
                            .min(distance - hostile.params.attack_range);
                        if step > 0.0 {
                            let (new_pos, _) = step_towards(npc_pos, target_pos, step);
                            npc_pos = new_pos;
                        }
                        moved = true;
                    }
                }
                _ => {

                    if hostile.in_combat_stance {
                        hostile.in_combat_stance = false;
                        packets_for_all.push(stance_packet(npc_guid_value, false));
                    }

                    if distance_from_spawn > ARRIVE_EPSILON {
                        hostile.state = HostileNpcAiState::Returning;
                        let (new_pos, rot) = step_towards(
                            npc_pos,
                            hostile.spawn_pos,
                            hostile.params.move_speed * delta_seconds,
                        );
                        npc_pos = new_pos;
                        new_rot = rot;
                        moved = true;
                    } else if !matches!(hostile.state, HostileNpcAiState::Idle) {

                        hostile.state = HostileNpcAiState::Idle;
                        hostile.hp = hostile.params.max_health;
                        npc_pos = hostile.spawn_pos;
                        new_rot = hostile.spawn_rot;
                        moved = true;
                    }
                }
            }

            if moved {
                packets_for_all.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: UpdatePlayerPosition {
                        guid: npc_guid_value,
                        pos_x: npc_pos.x,
                        pos_y: npc_pos.y,
                        pos_z: npc_pos.z,
                        rot_x: new_rot.x,
                        rot_y: new_rot.y,
                        rot_z: new_rot.z,
                        character_state: 1,
                        unknown: 0,
                    },
                }));
            }
        }
    }

    if let Some(npc_character) = characters_write.get_mut(&npc_guid_value) {
        npc_character.stats.pos = npc_pos;
        npc_character.stats.rot = new_rot;
        npc_character.stats.character_type = CharacterType::HostileNpc(Box::new(hostile));
    }

    if !packets_for_all.is_empty() {
        broadcasts.push(Broadcast::Multi(nearby_players.to_vec(), packets_for_all));
    }
    broadcasts
}

#[allow(clippy::too_many_arguments)]
fn fire_at_player(
    hostile: &mut HostileNpc,
    npc_guid_value: u64,
    npc_pos: Pos,
    npc_scale: f32,
    npc_rot: Pos,
    target: u32,
    target_pos: Pos,
    instance_guid: u64,
    now: Instant,
) -> Vec<Vec<u8>> {
    let params = &hostile.params;
    let mut packets = Vec::new();

    hostile.next_attack_ready = now + params.attack_cooldown;
    hostile.shot_counter = hostile.shot_counter.wrapping_add(1);

    let npc_index = ((npc_guid_value >> 40) & 0xff) as u16;
    let projectile_index = (npc_index << 8) | (hostile.shot_counter & 0xff);
    let projectile_guid = npc_guid(PROJECTILE_DISCRIMINANT, instance_guid, projectile_index);

    let damage = thread_rng().gen_range(params.attack_damage_min..=params.attack_damage_max);

    let origin = Pos {
        x: npc_pos.x + npc_rot.x * PROJECTILE_SPAWN_FORWARD * npc_scale,
        y: npc_pos.y + PROJECTILE_SPAWN_HEIGHT * npc_scale,
        z: npc_pos.z + npc_rot.z * PROJECTILE_SPAWN_FORWARD * npc_scale,
        w: 1.0,
    };
    let distance = distance3_pos(origin, target_pos).max(0.1);
    let flight_seconds = distance / params.projectile_speed.max(1.0);

    packets.push(GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: QueueAnimation {
            character_guid: npc_guid_value,
            animation_id: params.attack_animation_id,
            queue_pos: 0,
            delay_seconds: 0.0,
            duration_seconds: 1.0,
        },
    }));

    if params.muzzle_flash_effect_id != 0 {
        packets.push(GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: PlayCompositeEffect {
                guid: npc_guid_value,
                triggered_by_guid: 0,
                composite_effect: params.muzzle_flash_effect_id,
                delay_millis: 0,
                duration_millis: 500,
                pos: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
            },
        }));
    }

    let flight_millis = (flight_seconds * 1000.0) as u32;
    packets.extend(bolt_packets(
        projectile_guid,
        params.projectile_model_id,
        params.projectile_scale,
        params.projectile_effect_id,
        params.projectile_speed,
        origin,
        npc_rot,
        player_guid(target),
        flight_millis,
    ));

    if params.projectile_hit_effect_id != 0 {
        packets.push(GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: PlayCompositeEffect {
                guid: player_guid(target),
                triggered_by_guid: 0,
                composite_effect: params.projectile_hit_effect_id,
                delay_millis: flight_millis,
                duration_millis: 500,
                pos: Pos {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                    w: 0.0,
                },
            },
        }));
    }

    hostile.pending_shots.push(PendingShot {
        target,
        damage,
        impact_at: now + Duration::from_secs_f32(flight_seconds),
        projectile_guid,
    });

    packets
}

#[allow(clippy::too_many_arguments)]
pub fn bolt_packets(
    projectile_guid: u64,
    model_id: u32,
    scale: f32,
    bolt_effect_id: u32,
    speed: f32,
    origin: Pos,
    rot: Pos,
    target_guid: u64,
    flight_millis: u32,
) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    packets.push(GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: AddNpc {
            guid: projectile_guid,
            name_id: 0,
            model_id,
            unknown3: false,
            chat_text_color: Character::DEFAULT_CHAT_TEXT_COLOR,
            chat_bubble_color: Character::DEFAULT_CHAT_BUBBLE_COLOR,
            chat_scale: 1,
            scale,
            pos: origin,
            rot,
            spawn_animation_id: -1,
            attachments: vec![],
            hostility: Hostility::Neutral,
            unknown10: 1,
            texture_alias: "".to_string(),
            tint_name: "".to_string(),
            tint_id: 0,
            unknown11: true,
            offset_y: 0.0,

            composite_effect: bolt_effect_id,
            wield_type: WieldType::None,
            name_override: "".to_string(),
            hide_name: true,
            name_offset_x: 0.0,
            name_offset_y: 0.0,
            name_offset_z: 0.0,
            terrain_object_id: 0,
            enable_attachments: false,
            speed,
            unknown21: false,
            interactable_size_pct: 0,
            unknown23: -1,
            unknown24: -1,
            looping_animation_id: -1,
            unknown26: false,
            disable_gravity: true,
            sub_title_id: 0,
            one_shot_animation_id: -1,
            temporary_appearance: 0,
            effects: vec![],
            disable_interact_popup: true,
            unknown33: 0,
            unknown34: false,
            show_health: false,
            hide_despawn_fade: true,
            enable_tilt: false,
            base_attachment_group: BaseAttachmentGroup {
                unknown1: 0,
                unknown2: "".to_string(),
                unknown3: "".to_string(),
                unknown4: 0,
                unknown5: "".to_string(),
            },
            tilt: Pos {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 0.0,
            },
            unknown40: 0,
            bounce_area_id: -1,
            image_set_id: 0,
            collision: false,
            rider_guid: 0,
            npc_type: 2,
            interact_popup_radius: 0.0,
            target: Target::default(),
            variables: vec![],
            rail_id: 0,
            rail_elapsed_seconds: 0.0,
            rail_offset: Pos {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                w: 0.0,
            },
            unknown54: 0,
            rail_unknown1: 0.0,
            rail_unknown2: 0.0,
            rail_unknown3: 0.0,
            pet_customization_model_name1: "".to_string(),
            pet_customization_model_name2: "".to_string(),
            pet_customization_model_name3: "".to_string(),
            override_terrain_model: false,
            hover_glow: 0,
            hover_description: 0,
            fly_over_effect: 0,
            unknown65: 0,
            unknown66: 0,
            unknown67: 0,
            disable_move_to_interact: true,
            unknown69: 0.0,
            unknown70: 0.0,
            unknown71: 0,
            icon_id: Icon::None,
        },
    }));

    packets.push(GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: SeekTarget {
            guid: projectile_guid,
            target_id: target_guid,
            initial_speed: speed,
            acceleration: 0.0,
            max_speed: speed,
            unknown1: 0.0,
            unknown2: 0.0,
            orientation: rot,
        },
    }));

    packets.push(GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: RemoveGracefully {
            guid: projectile_guid,
            use_death_animation: false,
            delay_millis: flight_millis,
            composite_effect_delay_millis: 0,
            composite_effect: 0,
            fade_duration_millis: PROJECTILE_IMPACT_FADE_MILLIS,
        },
    }));

    packets
}

pub fn kill_hostile_npcs_near_player(
    sender: u32,
    game_server: &GameServer,
) -> Vec<Broadcast> {
    let now = Instant::now();
    game_server
        .lock_enforcer()
        .read_characters(|characters_table_read_handle| {

            let (npcs, nearby_players, instance_guid) = characters_table_read_handle
                .index1(player_guid(sender))
                .map(|(_, instance_guid, chunk)| {
                    let range = (
                        CharacterCategory::NpcHostile,
                        instance_guid,
                        Character::MIN_CHUNK,
                    )
                        ..=(
                            CharacterCategory::NpcHostile,
                            instance_guid,
                            Character::MAX_CHUNK,
                        );
                    let npcs: Vec<u64> = characters_table_read_handle
                        .keys_by_index1_range(range)
                        .collect();
                    let nearby_players = ZoneInstance::all_players_nearby(
                        chunk,
                        instance_guid,
                        characters_table_read_handle,
                    );
                    (npcs, nearby_players, instance_guid)
                })
                .unwrap_or_default();

            CharacterLockRequest {
                read_guids: Vec::new(),
                write_guids: npcs.clone(),
                character_consumer: move |_, _, mut characters_write, _| {
                    let mut packets = Vec::new();
                    let mut killed = 0;
                    for npc_guid_value in npcs {
                        if let Some(npc_character) = characters_write.get_mut(&npc_guid_value) {
                            let kill_packets = kill_hostile_npc(npc_character, now);
                            if !kill_packets.is_empty() {
                                killed += 1;
                                packets.extend(kill_packets);
                            }
                        }
                    }
                    info!(
                        "[NPC] /killnpc from player {}: killed {} hostile NPC(s) in instance {}",
                        sender, killed, instance_guid
                    );
                    if packets.is_empty() {
                        Vec::new()
                    } else {
                        vec![Broadcast::Multi(nearby_players, packets)]
                    }
                },
            }
        })
}

fn stance_packet(npc_guid_value: u64, enter: bool) -> Vec<u8> {
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: SetAnimation {
            character_guid: npc_guid_value,
            animation_id: if enter { COMBAT_STANCE_ANIMATION_ID } else { 0 },
            animation_group_id: -1,
            override_animation: enter,
        },
    })
}

fn step_towards(from: Pos, target: Pos, step_size: f32) -> (Pos, Pos) {
    let dx = target.x - from.x;
    let dy = target.y - from.y;
    let dz = target.z - from.z;
    let length = (dx * dx + dy * dy + dz * dz).sqrt();
    let rot = facing(from, target);
    if length <= step_size || length == 0.0 {
        return (target, rot);
    }
    let scale = step_size / length;
    (
        Pos {
            x: from.x + dx * scale,
            y: from.y + dy * scale,
            z: from.z + dz * scale,
            w: from.w,
        },
        rot,
    )
}

pub fn facing(from: Pos, to: Pos) -> Pos {
    let dx = to.x - from.x;
    let dz = to.z - from.z;
    let length = (dx * dx + dz * dz).sqrt();
    if length == 0.0 {
        return Pos {
            x: 0.0,
            y: 0.0,
            z: 1.0,
            w: 1.0,
        };
    }
    Pos {
        x: dx / length,
        y: 0.0,
        z: dz / length,
        w: 1.0,
    }
}
