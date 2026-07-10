use std::io::Cursor;

use byteorder::{LittleEndian, ReadBytesExt};
use packet_serialize::DeserializePacket;

use crate::{
    debug,
    game_server::{
        handlers::{guid::IndexedGuid, lock_enforcer::CharacterLockRequest, zone::ZoneInstance},
        packets::{
            player_update::{Customization, CustomizationSlot, UpdateCustomizations},
            portrait::PortraitOpCode,
            tunnel::TunneledPacket,
            GamePacket,
        },
        Broadcast, CharacterType, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
    info,
};

use super::{inventory::customizations_from_guids, unique_guid::player_guid};

pub fn process_portrait_packet(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u16::<LittleEndian>()?;

    debug!(
        "[PORTRAIT] Received portrait packet: sub-opcode=0x{:02x} ({}) from sender {}",
        raw_op_code, raw_op_code, sender
    );

    let position = cursor.position() as usize;
    let remaining = &cursor.get_ref()[position..];
    debug!(
        "[PORTRAIT] Remaining data ({} bytes): {:02x?}",
        remaining.len(),
        remaining
    );

    match PortraitOpCode::try_from(raw_op_code) {
        Ok(op_code) => match op_code {
            PortraitOpCode::ApplyCustomization => {
                debug!("[PORTRAIT] Processing ApplyCustomization");
                process_apply_customization(game_server, cursor, sender)
            }
            PortraitOpCode::SetPortrait => {
                debug!("[PORTRAIT] Processing SetPortrait");
                process_set_portrait(game_server, cursor, sender)
            }
        },
        Err(_) => {
            debug!(
                "[PORTRAIT] Unknown portrait sub-opcode: 0x{:02x} ({})",
                raw_op_code, raw_op_code
            );

            Ok(Vec::new())
        }
    }
}

fn process_apply_customization(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let customization_type = cursor.read_u8()?;
    let customization_value = cursor.read_u32::<LittleEndian>()?;
    let _padding = cursor.read_u32::<LittleEndian>()?;

    debug!(
        "[PORTRAIT] ApplyCustomization: type={}, value={}",
        customization_type, customization_value
    );

    let customization = game_server.customizations().get(&customization_value);

    if let Some(cust) = customization {
        debug!(
            "[PORTRAIT] Found customization: guid={}, slot={:?}, param1={}, param2={}",
            cust.guid,
            cust.customization_slot,
            cust.customization_param1,
            cust.customization_param2
        );

        let cust_clone = cust.clone();
        return apply_customization_to_player(game_server, sender, cust_clone);
    }

    if let Some(customization_guids) = game_server
        .customization_item_mappings()
        .get(&customization_value)
    {
        debug!(
            "[PORTRAIT] Found item mapping for item_guid {}: {:?}",
            customization_value, customization_guids
        );

        let customizations: Vec<Customization> = customizations_from_guids(
            customization_guids.iter().copied(),
            game_server.customizations(),
        );

        if !customizations.is_empty() {
            debug!(
                "[PORTRAIT] Found {} customizations from item mapping",
                customizations.len()
            );

            for cust in customizations {
                apply_customization_to_player(game_server, sender, cust)?;
            }
            return Ok(Vec::new());
        }
    }

    debug!(
        "[PORTRAIT] Customization value {} not found in customizations or item mappings",
        customization_value
    );

    Ok(Vec::new())
}

fn apply_customization_to_player(
    game_server: &GameServer,
    sender: u32,
    customization: Customization,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |characters_table_read_handle, _, mut characters_write, _| {
                let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender))
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Unknown player {} tried to apply customization", sender),
                    ));
                };

                let CharacterType::Player(player) =
                    &mut character_write_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Non-player character {} tried to apply customization",
                            sender
                        ),
                    ));
                };

                debug!(
                    "[PORTRAIT] Applying customization: slot={:?}, guid={}",
                    customization.customization_slot, customization.guid
                );
                player
                    .customizations
                    .insert(customization.customization_slot, customization.guid);

                if let Some(player_repos) = game_server.player_repositories() {
                    let player_guid_val = player_guid(sender);
                    let cust_for_db = customization.clone();

                    debug!(
                        "[PORTRAIT] Persisting to database for player {}",
                        player_guid_val
                    );

                    if let Ok(rt) =
                        Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
                    {
                        rt.block_on(async {
                            let result = match cust_for_db.customization_slot {
                                CustomizationSlot::HeadModel => {
                                    debug!(
                                        "[PORTRAIT] Updating HeadModel: param1={}, guid={}",
                                        cust_for_db.customization_param1, cust_for_db.guid
                                    );
                                    player_repos
                                        .appearance
                                        .update_head_model(
                                            player_guid_val,
                                            &cust_for_db.customization_param1,
                                            cust_for_db.guid as i32,
                                        )
                                        .await
                                }
                                CustomizationSlot::HairStyle => {
                                    debug!("[PORTRAIT] Updating HairStyle");
                                    player_repos
                                        .appearance
                                        .update_hair_style(
                                            player_guid_val,
                                            &cust_for_db.customization_param1,
                                            cust_for_db.guid as i32,
                                        )
                                        .await
                                }
                                CustomizationSlot::SkinTone => {
                                    debug!("[PORTRAIT] Updating SkinTone");
                                    player_repos
                                        .appearance
                                        .update_skin_tone(
                                            player_guid_val,
                                            &cust_for_db.customization_param1,
                                            cust_for_db.guid as i32,
                                        )
                                        .await
                                }
                                CustomizationSlot::FacePattern => {
                                    debug!("[PORTRAIT] Updating FacePattern");
                                    player_repos
                                        .appearance
                                        .update_face_pattern(
                                            player_guid_val,
                                            &cust_for_db.customization_param1,
                                            cust_for_db.guid as i32,
                                        )
                                        .await
                                }
                                CustomizationSlot::BodyModel => {
                                    debug!("[PORTRAIT] Updating BodyModel");
                                    player_repos
                                        .appearance
                                        .update_body_model(
                                            player_guid_val,
                                            cust_for_db.customization_param2 as i32,
                                            cust_for_db.guid as i32,
                                        )
                                        .await
                                }
                                CustomizationSlot::HairColor => {
                                    debug!("[PORTRAIT] Updating HairColor");
                                    player_repos
                                        .appearance
                                        .update_hair_color(
                                            player_guid_val,
                                            cust_for_db.customization_param2 as i32,
                                        )
                                        .await
                                }
                                CustomizationSlot::EyeColor => {
                                    debug!("[PORTRAIT] Updating EyeColor");
                                    player_repos
                                        .appearance
                                        .update_eye_color(
                                            player_guid_val,
                                            cust_for_db.customization_param2 as i32,
                                        )
                                        .await
                                }
                                CustomizationSlot::FacialHair => {
                                    debug!("[PORTRAIT] Updating FacialHair");
                                    player_repos
                                        .appearance
                                        .update_facial_hair(
                                            player_guid_val,
                                            &cust_for_db.customization_param1,
                                        )
                                        .await
                                }
                                CustomizationSlot::None => {
                                    debug!("[PORTRAIT] ⏭Skipping None slot");
                                    Ok(())
                                }
                            };

                            if let Err(e) = result {
                                debug!("[PORTRAIT] Database update failed: {}", e);
                            } else {
                                debug!("[PORTRAIT] Database update successful!");
                            }
                        });
                    }
                } else {
                    debug!("[PORTRAIT] No player_repositories available (YAML mode?)");
                }

                let (_, instance_guid, chunk) = character_write_handle.index1();
                let nearby_players = ZoneInstance::all_players_nearby(
                    chunk,
                    instance_guid,
                    characters_table_read_handle,
                );

                let update_packet = TunneledPacket {
                    unknown1: true,
                    inner: UpdateCustomizations {
                        guid: player_guid(sender),
                        is_preview: false,
                        customizations: vec![customization.clone()],
                    },
                };

                debug!(
                    "[PORTRAIT] Broadcasting customization update to {} nearby players",
                    nearby_players.len()
                );

                Ok(vec![Broadcast::Multi(
                    nearby_players,
                    vec![GamePacket::serialize(&update_packet)],
                )])
            },
        })
}

fn process_set_portrait(
    _game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    _sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let player_guid = cursor.read_u32::<LittleEndian>()?;
    let unknown1 = cursor.read_u32::<LittleEndian>()?;
    let portrait_type: String = DeserializePacket::deserialize(cursor)?;

    debug!(
        "[PORTRAIT] SetPortrait: player_guid={}, unknown={}, portrait_type={}",
        player_guid, unknown1, portrait_type
    );

    Ok(Vec::new())
}
