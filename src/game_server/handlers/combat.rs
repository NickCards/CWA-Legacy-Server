

use std::{
    collections::BTreeMap,
    io::Cursor,
    time::{Duration, Instant},
};

use byteorder::{LittleEndian, ReadBytesExt};
use packet_serialize::DeserializePacket;
use rand::{thread_rng, Rng};

use crate::game_server::{
    packets::{
        ability::{AbilityOpCode, RequestStartCast, ACTION_BAR_TYPE_WEAPON},
        combat::{AutoAttackTarget, CombatOpCode, ProcessedAttack, SingleAttackTarget},
        item::WieldType,
        player_update::{PlayCompositeEffect, QueueAnimation},
        tunnel::TunneledPacket,
        GamePacket, Pos,
    },
    Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
};
use crate::info;

use super::{
    character::{Character, CharacterCategory, CharacterType},
    distance3_pos,
    guid::GuidTableIndexer,
    hostile_npc::{bolt_packets, facing, kill_hostile_npc},
    lock_enforcer::{CharacterLockRequest, CharacterWriteGuard},
    unique_guid::{npc_guid, player_guid, PROJECTILE_DISCRIMINANT},
    zone::ZoneInstance,
};

const PLAYER_ATTACK_DAMAGE_MIN: i32 = 115;
const PLAYER_ATTACK_DAMAGE_MAX: i32 = 135;

pub const PLAYER_ATTACK_COOLDOWN: Duration = Duration::from_millis(1000);

const PLAYER_ATTACK_RANGE: f32 = 25.0;

const PLAYER_ATTACK_ANIMATION_GROUP: i32 = 1501;

const UNARMED_ATTACK_ANIMATION: i32 = 1000;

const PLAYER_BOLT_MODEL_ID: u32 = 44;
const PLAYER_BOLT_SPEED: f32 = 60.0;

const PLAYER_BOLT_SPAWN_HEIGHT: f32 = 1.5;
const PLAYER_BOLT_SPAWN_FORWARD: f32 = 0.75;

const PLAYER_BOLT_SPAWN_RIGHT: f32 = -0.25;

const MELEE_HIT_DELAY_MILLIS: u32 = 300;

struct WeaponVisuals {
    animation_id: i32,

    muzzle_flash_effect_id: u32,

    bolt_effect_id: u32,

    hit_effect_id: u32,
}

fn weapon_visuals(wield_type: WieldType) -> WeaponVisuals {
    match wield_type {
        WieldType::SingleSaber
        | WieldType::StaffSaber
        | WieldType::ReverseSingleSaber
        | WieldType::DualSaber
        | WieldType::Staff => WeaponVisuals {
            animation_id: PLAYER_ATTACK_ANIMATION_GROUP,
            muzzle_flash_effect_id: 0,
            bolt_effect_id: 0,
            hit_effect_id: 2622,
        },
        WieldType::SinglePistol | WieldType::DualPistol => WeaponVisuals {
            animation_id: PLAYER_ATTACK_ANIMATION_GROUP,
            muzzle_flash_effect_id: 2576,
            bolt_effect_id: 2216,
            hit_effect_id: 2560,
        },
        WieldType::Rifle => WeaponVisuals {
            animation_id: PLAYER_ATTACK_ANIMATION_GROUP,
            muzzle_flash_effect_id: 2559,
            bolt_effect_id: 2220,
            hit_effect_id: 2560,
        },
        WieldType::SniperRifle => WeaponVisuals {
            animation_id: PLAYER_ATTACK_ANIMATION_GROUP,
            muzzle_flash_effect_id: 2584,
            bolt_effect_id: 2223,
            hit_effect_id: 2588,
        },

        WieldType::RocketLauncher | WieldType::FlameThrower | WieldType::HeavyCannon => {
            WeaponVisuals {
                animation_id: PLAYER_ATTACK_ANIMATION_GROUP,
                muzzle_flash_effect_id: 2559,
                bolt_effect_id: 2220,
                hit_effect_id: 2560,
            }
        }

        WieldType::Bow | WieldType::Sparklers => WeaponVisuals {
            animation_id: PLAYER_ATTACK_ANIMATION_GROUP,
            muzzle_flash_effect_id: 0,
            bolt_effect_id: 0,
            hit_effect_id: 0,
        },
        WieldType::None | WieldType::Misc => WeaponVisuals {
            animation_id: UNARMED_ATTACK_ANIMATION,
            muzzle_flash_effect_id: 0,
            bolt_effect_id: 0,
            hit_effect_id: 0,
        },
    }
}

pub fn process_combat_packet(
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u16::<LittleEndian>()?;
    match CombatOpCode::try_from(raw_op_code) {
        Ok(CombatOpCode::AutoAttackTarget) => {
            let packet = AutoAttackTarget::deserialize(cursor)?;
            info!(
                "[Combat] player {} auto-attack on, requested target {:#x}",
                sender, packet.target_guid
            );
            Ok(begin_player_attack(
                sender,
                packet.target_guid,
                true,
                game_server,
            ))
        }
        Ok(CombatOpCode::SingleAttackTarget) => {
            let packet = SingleAttackTarget::deserialize(cursor)?;
            info!(
                "[Combat] player {} single attack, requested target {:#x}",
                sender, packet.target_guid
            );
            Ok(begin_player_attack(
                sender,
                packet.target_guid,
                false,
                game_server,
            ))
        }
        Ok(CombatOpCode::AutoAttackOff) => {
            info!("[Combat] player {} auto-attack off", sender);
            Ok(stop_player_attack(sender, game_server))
        }
        Ok(op_code) => {
            info!(
                "[Combat] player {} sent unimplemented combat op code {:?}",
                sender, op_code
            );
            Ok(Vec::new())
        }
        Err(_) => Err(ProcessPacketError::new(
            ProcessPacketErrorType::UnknownOpCode,
            format!("Unknown combat op code: {}", raw_op_code),
        )),
    }
}

pub fn process_ability_packet(
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u16::<LittleEndian>()?;
    match AbilityOpCode::try_from(raw_op_code) {
        Ok(AbilityOpCode::RequestStartCast) => {
            let packet = RequestStartCast::deserialize(cursor)?;
            if packet.action_bar_type != ACTION_BAR_TYPE_WEAPON {
                info!(
                    "[Combat] player {} cast from unhandled action bar {} (slot {})",
                    sender, packet.action_bar_type, packet.slot_index
                );
                return Ok(Vec::new());
            }

            Ok(begin_player_attack(
                sender,
                packet.target.target_guid(),
                false,
                game_server,
            ))
        }

        Ok(AbilityOpCode::RequestDefinition) => Ok(Vec::new()),
        Ok(op_code) => {
            info!(
                "[Combat] player {} sent unimplemented ability op code {:?}",
                sender, op_code
            );
            Ok(Vec::new())
        }
        Err(_) => Err(ProcessPacketError::new(
            ProcessPacketErrorType::UnknownOpCode,
            format!("Unknown ability op code: {}", raw_op_code),
        )),
    }
}

fn begin_player_attack(
    sender: u32,
    requested_target: u64,
    auto: bool,
    game_server: &GameServer,
) -> Vec<Broadcast> {
    let now = Instant::now();
    game_server
        .lock_enforcer()
        .read_characters(|characters_table_read_handle| {
            let (npcs, nearby_players) = characters_table_read_handle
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
                    (npcs, nearby_players)
                })
                .unwrap_or_default();

            let mut write_guids = npcs.clone();
            write_guids.push(player_guid(sender));

            CharacterLockRequest {
                read_guids: Vec::new(),
                write_guids,
                character_consumer: move |_, _, mut characters_write, _| {
                    let Some(player_pos) = player_position(sender, &characters_write) else {
                        return Vec::new();
                    };

                    let target = if is_living_hostile_npc(requested_target, &npcs, &characters_write)
                    {
                        Some(requested_target)
                    } else {
                        closest_living_hostile_npc(player_pos, &npcs, &characters_write)
                    };

                    let Some(target) = target else {
                        set_player_combat_state(sender, None, false, &mut characters_write);
                        return Vec::new();
                    };

                    set_player_combat_state(sender, Some(target), auto, &mut characters_write);
                    player_attack_npc(sender, target, &nearby_players, &mut characters_write, now)
                },
            }
        })
}

fn stop_player_attack(sender: u32, game_server: &GameServer) -> Vec<Broadcast> {
    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: Vec::new(),
            write_guids: vec![player_guid(sender)],
            character_consumer: move |_, _, mut characters_write, _| {
                set_player_combat_state(sender, None, false, &mut characters_write);
                Vec::new()
            },
        })
}

pub fn tick_player_auto_attacks(
    npcs_with_players: &[(u64, Vec<u32>)],
    characters_write: &mut BTreeMap<u64, CharacterWriteGuard>,
    now: Instant,
) -> Vec<Broadcast> {
    let mut broadcasts = Vec::new();
    let mut ticked_players: Vec<u32> = Vec::new();

    for (npc_guid_value, nearby_players) in npcs_with_players {
        for player in nearby_players {
            if ticked_players.contains(player) {
                continue;
            }
            let Some(player_character) = characters_write.get(&player_guid(*player)) else {
                continue;
            };
            let CharacterType::Player(ref player_data) = player_character.stats.character_type
            else {
                continue;
            };
            if !player_data.auto_attacking
                || player_data.combat_target != Some(*npc_guid_value)
                || now < player_data.next_attack_ready
            {
                continue;
            }
            ticked_players.push(*player);
            broadcasts.append(&mut player_attack_npc(
                *player,
                *npc_guid_value,
                nearby_players,
                characters_write,
                now,
            ));
        }
    }

    broadcasts
}

fn player_attack_npc(
    attacker: u32,
    npc_guid_value: u64,
    nearby_players: &[u32],
    characters_write: &mut BTreeMap<u64, CharacterWriteGuard>,
    now: Instant,
) -> Vec<Broadcast> {
    let Some(player_pos) = player_position(attacker, characters_write) else {
        return Vec::new();
    };
    {
        let Some(player_character) = characters_write.get(&player_guid(attacker)) else {
            return Vec::new();
        };
        let CharacterType::Player(ref player_data) = player_character.stats.character_type else {
            return Vec::new();
        };
        if now < player_data.next_attack_ready {
            return Vec::new();
        }
    }

    let (npc_pos, max_hp, hp_before) = {
        let Some(npc_character) = characters_write.get(&npc_guid_value) else {
            set_player_combat_state(attacker, None, false, characters_write);
            return Vec::new();
        };
        let CharacterType::HostileNpc(ref hostile) = npc_character.stats.character_type else {
            set_player_combat_state(attacker, None, false, characters_write);
            return Vec::new();
        };
        if hostile.is_dead() || !npc_character.stats.is_spawned {
            set_player_combat_state(attacker, None, false, characters_write);
            return Vec::new();
        }
        (
            npc_character.stats.pos,
            hostile.params.max_health,
            hostile.hp,
        )
    };

    let distance = distance3_pos(player_pos, npc_pos);
    if distance > PLAYER_ATTACK_RANGE {

        return Vec::new();
    }

    let mut wield_type = WieldType::None;
    let mut shot_index = 0u16;
    if let Some(player_character) = characters_write.get_mut(&player_guid(attacker)) {
        wield_type = player_character.stats.wield_type();
        if let CharacterType::Player(ref mut player_data) = player_character.stats.character_type {
            player_data.next_attack_ready = now + PLAYER_ATTACK_COOLDOWN;
            player_data.shot_counter = player_data.shot_counter.wrapping_add(1);
            shot_index = player_data.shot_counter;
        }
    }

    let damage = thread_rng().gen_range(PLAYER_ATTACK_DAMAGE_MIN..=PLAYER_ATTACK_DAMAGE_MAX);
    let visuals = weapon_visuals(wield_type);
    let aim = facing(player_pos, npc_pos);
    let mut packets = Vec::new();

    packets.push(GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: QueueAnimation {
            character_guid: player_guid(attacker),
            animation_id: visuals.animation_id,
            queue_pos: 0,
            delay_seconds: 0.0,
            duration_seconds: 1.0,
        },
    }));

    if visuals.muzzle_flash_effect_id != 0 {
        packets.push(GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: PlayCompositeEffect {
                guid: player_guid(attacker),
                triggered_by_guid: 0,
                composite_effect: visuals.muzzle_flash_effect_id,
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

    let mut impact_delay_millis = MELEE_HIT_DELAY_MILLIS;
    if visuals.bolt_effect_id != 0 {
        let flight_millis = (distance / PLAYER_BOLT_SPEED * 1000.0) as u32;
        impact_delay_millis = flight_millis;

        let origin = Pos {
            x: player_pos.x + aim.x * PLAYER_BOLT_SPAWN_FORWARD + aim.z * PLAYER_BOLT_SPAWN_RIGHT,
            y: player_pos.y + PLAYER_BOLT_SPAWN_HEIGHT,
            z: player_pos.z + aim.z * PLAYER_BOLT_SPAWN_FORWARD - aim.x * PLAYER_BOLT_SPAWN_RIGHT,
            w: 1.0,
        };

        let projectile_index =
            0x8000 | (((attacker & 0x7f) as u16) << 8) | (shot_index & 0xff);
        let instance_guid = npc_guid_value & 0x0000_00ff_ffff_ffff;
        let projectile_guid = npc_guid(PROJECTILE_DISCRIMINANT, instance_guid, projectile_index);
        packets.extend(bolt_packets(
            projectile_guid,
            PLAYER_BOLT_MODEL_ID,
            1.0,
            visuals.bolt_effect_id,
            PLAYER_BOLT_SPEED,
            origin,
            aim,
            npc_guid_value,
            flight_millis,
        ));
    }

    if visuals.hit_effect_id != 0 {
        packets.push(GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: PlayCompositeEffect {
                guid: npc_guid_value,
                triggered_by_guid: 0,
                composite_effect: visuals.hit_effect_id,
                delay_millis: impact_delay_millis,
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

    packets.push(GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: ProcessedAttack {
            unknown1: 0,
            attacker_guid: player_guid(attacker),
            target_guid: npc_guid_value,
            damage: damage as u32,
            target_max_hp: max_hp.max(0) as u32,
            composite_effect_id: 0,
            unknown7: false,
            suppress_hit_reaction: false,
            unknown9: 0,
            target_hp_before: hp_before.max(0) as u32,
        },
    }));

    let mut killed = false;
    if let Some(npc_character) = characters_write.get_mut(&npc_guid_value) {
        if let CharacterType::HostileNpc(ref mut hostile) = npc_character.stats.character_type {
            hostile.hp = (hostile.hp - damage).max(0);
            killed = hostile.hp == 0;
            info!(
                "[Combat] player {} hit NPC {:#x} for {} ({} hp left)",
                attacker, npc_guid_value, damage, hostile.hp
            );
        }
        if killed {
            packets.extend(kill_hostile_npc(npc_character, now));
        }
    }
    if killed {
        info!(
            "[Combat] player {} killed hostile NPC {:#x}",
            attacker, npc_guid_value
        );
        set_player_combat_state(attacker, None, false, characters_write);
    }

    vec![Broadcast::Multi(nearby_players.to_vec(), packets)]
}

fn player_position(
    player: u32,
    characters_write: &BTreeMap<u64, CharacterWriteGuard>,
) -> Option<crate::game_server::packets::Pos> {
    characters_write
        .get(&player_guid(player))
        .map(|character| character.stats.pos)
}

fn set_player_combat_state(
    player: u32,
    combat_target: Option<u64>,
    auto_attacking: bool,
    characters_write: &mut BTreeMap<u64, CharacterWriteGuard>,
) {
    if let Some(player_character) = characters_write.get_mut(&player_guid(player)) {
        if let CharacterType::Player(ref mut player_data) = player_character.stats.character_type {
            player_data.combat_target = combat_target;
            player_data.auto_attacking = auto_attacking;
        }
    }
}

fn is_living_hostile_npc(
    guid: u64,
    npcs: &[u64],
    characters_write: &BTreeMap<u64, CharacterWriteGuard>,
) -> bool {
    npcs.contains(&guid)
        && characters_write
            .get(&guid)
            .map(|npc_character| match &npc_character.stats.character_type {
                CharacterType::HostileNpc(hostile) => {
                    !hostile.is_dead() && npc_character.stats.is_spawned
                }
                _ => false,
            })
            .unwrap_or(false)
}

fn closest_living_hostile_npc(
    player_pos: crate::game_server::packets::Pos,
    npcs: &[u64],
    characters_write: &BTreeMap<u64, CharacterWriteGuard>,
) -> Option<u64> {
    let mut closest: Option<(u64, f32)> = None;
    for npc_guid_value in npcs {
        if !is_living_hostile_npc(*npc_guid_value, npcs, characters_write) {
            continue;
        }
        let Some(npc_character) = characters_write.get(npc_guid_value) else {
            continue;
        };
        let distance = distance3_pos(player_pos, npc_character.stats.pos);
        if distance <= PLAYER_ATTACK_RANGE
            && closest.map(|(_, d)| distance < d).unwrap_or(true)
        {
            closest = Some((*npc_guid_value, distance));
        }
    }
    closest.map(|(guid, _)| guid)
}
