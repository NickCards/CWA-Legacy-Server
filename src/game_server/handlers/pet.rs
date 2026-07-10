use std::{collections::BTreeMap, io::Cursor};

use byteorder::ReadBytesExt;
use packet_serialize::DeserializePacket;

use crate::{
    database::repositories::PetConfigRow,
    game_server::{
        packets::{
            item::{BaseAttachmentGroup, WieldType},
            pet::{PetActive, PetOpCode, PetSummonRequest},
            player_data::{
                BattleClassItem, Item2, ItemGuid, Pet, PetTrick, Unknown12, Unknown13, Unknown2,
            },
            player_update::{AddNpc, Hostility, Icon, RemoveGracefully, RemoveStandard},
            tunnel::TunneledPacket,
            update_position::UpdatePlayerPosition,
            Effect, GamePacket, Pos, Target,
        },
        Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
};

use super::{
    character::{Character, CharacterPet},
    guid::IndexedGuid,
    lock_enforcer::CharacterLockRequest,
    unique_guid::{pet_guid, player_guid},
    zone::ZoneInstance,
};

pub fn build_owned_pets<I>(
    owned_item_definition_ids: I,
    catalog: &BTreeMap<u32, PetConfigRow>,
) -> Vec<Pet>
where
    I: IntoIterator<Item = u32>,
{
    let mut owned = Vec::new();
    for item_id in owned_item_definition_ids {
        let Some(pet_id) = crate::game_server::handlers::store::synthetic_pet_id_for(item_id)
        else {
            continue;
        };
        let Some(pet) = catalog.get(&pet_id) else {
            continue;
        };
        owned.push(make_pet_packet_entry(pet));
    }
    owned
}

fn make_pet_packet_entry(pet: &PetConfigRow) -> Pet {
    Pet {
        pet_id: pet.guid,
        unknown2: false,
        unknown3: 0,
        food: 0.0,
        groom: 0.0,
        exercise: 0.0,
        happiness: 0.0,
        unknown8: false,
        pet_trick: vec![PetTrick {
            unknown1: 0,
            unknown2: Unknown2 {
                unknown1: 0,
                unknown2: 0,
                unknown3: 0,
                unknown4: 0,
                unknown5: 0,
                unknown6: 0,
                unknown7: 0,
                unknown8: 0,
                unknown9: false,
            },
        }],
        item_guid: vec![ItemGuid { guid: 0 }],
        battle_class_items: vec![BattleClassItem {
            item1: 0,
            item2: Item2 {
                unknown1: 0,
                unknown2: 0,
            },
        }],

        pet_name: pet.display_name.clone(),
        tint_id: 0,
        texture_alias: pet.texture_alias.clone(),
        icon_id: pet.icon_set_id,
        unknown10: false,
        unknown11: 0,
        unknown12: Unknown12 {
            unknown1: 0,
            unknown2: 0,
            unknown3: 0,
            unknown4: 0,
        },
        unknown13: Unknown13 {
            unknown1: 0,
            unknown2: 0,
            unknown3: 0,
            unknown4: 0,
            unknown5: 0,
            unknown6: 0,
            unknown7: 0,
            unknown8: 0,
        },
    }
}

pub fn process_pet_packet(
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u8()?;

    let pos = cursor.position() as usize;
    let payload: &[u8] = cursor.get_ref().get(pos..).unwrap_or(&[]);

    crate::debug!(
        "[PET/RX] player {} sub-op 0x{:02x} payload({} bytes): {:02x?}",
        sender,
        raw_op_code,
        payload.len(),
        payload
    );

    match PetOpCode::try_from(raw_op_code) {
        Ok(PetOpCode::PetSummon) => process_pet_summon(cursor, sender, game_server),
        Ok(op_code) => Err(ProcessPacketError::new(
            ProcessPacketErrorType::UnknownOpCode,
            format!(
                "Unimplemented pet sub-op {:?} (0x{:02x}) from player {}",
                op_code, raw_op_code, sender
            ),
        )),
        Err(_) => Err(ProcessPacketError::new(
            ProcessPacketErrorType::UnknownOpCode,
            format!(
                "Unknown pet sub-op 0x{:02x} from player {}",
                raw_op_code, sender
            ),
        )),
    }
}

fn process_pet_summon(
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let request = PetSummonRequest::deserialize(cursor)?;
    crate::debug!(
        "[PET/SUMMON] player {} pet_id {} summon_flag {}",
        sender,
        request.pet_id,
        request.summon_flag
    );

    let pet_npc_guid = pet_guid(player_guid(sender));
    let summon_flag = request.summon_flag;
    let pet_id = request.pet_id;

    let summon_payload: Option<(u32, u32, String, u32, String)> = if summon_flag != 0 {
        let Some(pet) = game_server.pets().get(&pet_id) else {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!(
                    "Player {} tried to summon unknown pet_id {} (not in the pet catalog)",
                    sender, pet_id
                ),
            ));
        };
        Some((
            pet.name_id,
            pet.pet_model_id,
            pet.texture_alias.clone(),
            pet.icon_set_id,
            pet.display_name.clone(),
        ))
    } else {
        None
    };

    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: Vec::new(),
            write_guids: vec![player_guid(sender)],
            character_consumer: |characters_table_read_handle,
                                 _,
                                 mut characters_write,
                                 _| {
                let Some(character) = characters_write.get_mut(&player_guid(sender)) else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Non-existent player {} tried to summon pet {}", sender, pet_id),
                    ));
                };

                let (_, instance_guid, chunk) = character.index1();
                let nearby = ZoneInstance::all_players_nearby(
                    chunk,
                    instance_guid,
                    characters_table_read_handle,
                );

                let (multi_packets, active_pet_id, active_npc_guid) = match &summon_payload {
                    None => {
                        crate::debug!(
                            "[PET/SUMMON] -> dismiss pet_npc_guid 0x{:016x} (player {})",
                            pet_npc_guid,
                            sender
                        );

                        character.stats.active_pet = None;

                        (
                            vec![
                                GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: RemoveStandard {
                                        guid: pet_npc_guid,
                                    },
                                }),
                                GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: RemoveGracefully {
                                        guid: pet_npc_guid,
                                        use_death_animation: false,
                                        delay_millis: 0,
                                        composite_effect_delay_millis: 0,
                                        composite_effect: 0,
                                        fade_duration_millis: 0,
                                    },
                                }),
                            ],
                            0u32,
                            0u64,
                        )
                    }
                    Some((pet_name_id, pet_model_id, pet_texture, pet_icon_id, pet_display_name)) => {
                        crate::debug!(
                            "[PET/SUMMON] -> spawn pet_npc_guid 0x{:016x} model {} at ({:.1}, {:.1}, {:.1}) for player {}",
                            pet_npc_guid,
                            pet_model_id,
                            character.stats.pos.x,
                            character.stats.pos.y,
                            character.stats.pos.z,
                            sender
                        );

                        character.stats.active_pet = Some(CharacterPet {
                            pet_id,
                            pet_npc_guid,
                        });

                        let player_speed = {
                            let raw = character.stats.speed.total();
                            if raw > 0.0 {
                                raw
                            } else {
                                PET_FALLBACK_SPEED
                            }
                        };
                        let (spawn_pos, spawn_rot) = behind_player_offset(
                            character.stats.pos,
                            character.stats.rot,
                            PET_FOLLOW_DISTANCE_M,
                        );
                        let packets = spawn_pet_npc(
                            pet_npc_guid,
                            *pet_name_id,
                            *pet_model_id,
                            pet_texture.clone(),
                            *pet_icon_id,
                            spawn_pos,
                            spawn_rot,
                            player_speed,
                            pet_display_name.clone(),
                        );
                        (packets, pet_id, pet_npc_guid)
                    }
                };

                let active_ack = GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: PetActive {
                        pet_id: active_pet_id,
                        npc_guid: active_npc_guid,
                    },
                });

                Ok(vec![
                    Broadcast::Multi(nearby, multi_packets),
                    Broadcast::Single(sender, vec![active_ack]),
                ])
            },
        })
}

const PET_FOLLOW_DISTANCE_M: f32 = 2.0;

const PET_FALLBACK_SPEED: f32 = 8.0;

fn behind_player_offset(pos: Pos, rot: Pos, distance: f32) -> (Pos, Pos) {
    let yaw = rot.y;
    let behind_x = pos.x - distance * yaw.cos();
    let behind_z = pos.z - distance * yaw.sin();
    let pet_pos = Pos {
        x: behind_x,
        y: pos.y,
        z: behind_z,
        w: pos.w,
    };
    (pet_pos, rot)
}

pub fn spawn_pet_npc(
    pet_npc_guid: u64,
    name_id: u32,
    model_id: u32,
    texture_alias: String,
    _icon_set_id: u32,
    pos: Pos,
    rot: Pos,
    speed: f32,
    display_name: String,
) -> Vec<Vec<u8>> {
    vec![GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: AddNpc {
            guid: pet_npc_guid,
            name_id,
            model_id,
            unknown3: false,
            chat_text_color: Character::DEFAULT_CHAT_TEXT_COLOR,
            chat_bubble_color: Character::DEFAULT_CHAT_BUBBLE_COLOR,
            chat_scale: 1,

            scale: 1.05,
            pos,
            rot,
            spawn_animation_id: 0,
            attachments: vec![],
            hostility: Hostility::Neutral,
            unknown10: 0,
            texture_alias,
            tint_name: "".to_string(),
            tint_id: 0,
            unknown11: true,
            offset_y: 0.0,
            composite_effect: 0,
            wield_type: WieldType::None,

            name_override: display_name,
            hide_name: false,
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
            disable_gravity: false,
            sub_title_id: 0,
            one_shot_animation_id: -1,
            temporary_appearance: 0,
            effects: Vec::<Effect>::new(),
            disable_interact_popup: true,
            unknown33: 0,
            unknown34: false,
            show_health: false,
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
            disable_move_to_interact: false,
            unknown69: 0.0,
            unknown70: 0.0,
            unknown71: 0,
            icon_id: Icon::None,
        },
    })]
}

pub fn broadcast_pet_follow(
    sender: u32,
    new_pos: Pos,
    new_rot: Pos,
    game_server: &GameServer,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![player_guid(sender)],
            write_guids: Vec::new(),
            character_consumer: move |characters_table_read_handle, characters_read, _, _| {
                let Some(character) = characters_read.get(&player_guid(sender)) else {
                    return Ok(Vec::new());
                };
                let Some(pet) = character.stats.active_pet else {
                    return Ok(Vec::new());
                };

                let (_, instance_guid, chunk) = character.index1();
                let nearby = ZoneInstance::all_players_nearby(
                    chunk,
                    instance_guid,
                    characters_table_read_handle,
                );

                let (pet_pos, pet_rot) =
                    behind_player_offset(new_pos, new_rot, PET_FOLLOW_DISTANCE_M);

                let pet_position = UpdatePlayerPosition {
                    guid: pet.pet_npc_guid,
                    pos_x: pet_pos.x,
                    pos_y: pet_pos.y,
                    pos_z: pet_pos.z,
                    rot_x: pet_rot.x,
                    rot_y: pet_rot.y,
                    rot_z: pet_rot.z,
                    character_state: 1,
                    unknown: 0,
                };

                Ok(vec![Broadcast::Multi(
                    nearby,
                    vec![GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: pet_position,
                    })],
                )])
            },
        })
}
