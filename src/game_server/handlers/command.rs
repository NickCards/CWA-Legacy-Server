use std::io::{Cursor, Read};

use byteorder::{LittleEndian, ReadBytesExt};
use packet_serialize::DeserializePacket;

use crate::game_server::{
    packets::{
        client_update::{ActivateProfile, AddProfileAbilitySetApl, UpdateProfileExperience},
        command::{CommandOpCode, InteractRequest},
        item::{EquipmentSlot, WieldType},
        player_update::{NameplateImage, NameplateImageId, UpdateWieldType},
        tunnel::TunneledPacket,
        GamePacket,
    },
    Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
};
use crate::{debug, info};

use super::{
    character::CharacterType,
    inventory::wield_type_from_slot,
    lock_enforcer::CharacterLockRequest,
    login::build_battle_class_for_switch,
    reference_data::{
        build_owned_profiles_status_packet, grant_battle_class, profile_for_unlock_sku,
    },
    unique_guid::player_guid,
    zone::interact_with_character,
};

pub fn process_command(
    game_server: &GameServer,
    sender: u32,
    cursor: &mut Cursor<&[u8]>,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u16::<LittleEndian>()?;
    match CommandOpCode::try_from(raw_op_code) {
        Ok(op_code) => match op_code {
            CommandOpCode::SelectPlayer => Ok(Vec::new()),
            CommandOpCode::InteractRequest => {
                let req = InteractRequest::deserialize(cursor)?;
                interact_with_character(player_guid(sender), req.target, game_server)
            }
            CommandOpCode::SetProfile => process_set_profile(game_server, sender, cursor),
            CommandOpCode::SetProfileByItemDefinitionId => {
                process_set_profile_by_item(game_server, sender, cursor)
            }
            CommandOpCode::RequestRewardPreviewUpdate => {
                let mut body = Vec::new();
                cursor.read_to_end(&mut body)?;
                info!(
                    "[BATTLE-CLASS]  RequestRewardPreviewUpdate (0x20) from {} body {:x?}",
                    sender, body
                );
                Ok(Vec::new())
            }
            _ => {
                let mut buffer = Vec::new();
                cursor.read_to_end(&mut buffer)?;
                Err(ProcessPacketError::new(
                    ProcessPacketErrorType::UnknownOpCode,
                    format!("Unimplemented command packet: {:?}, {:x?}", op_code, buffer),
                ))
            }
        },
        Err(_) => {
            let mut buffer = Vec::new();
            cursor.read_to_end(&mut buffer)?;
            Err(ProcessPacketError::new(
                ProcessPacketErrorType::UnknownOpCode,
                format!("Unknown command packet: {}, {:x?}", raw_op_code, buffer),
            ))
        }
    }
}

fn process_set_profile(
    game_server: &GameServer,
    sender: u32,
    cursor: &mut Cursor<&[u8]>,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut buffer = Vec::new();
    cursor.read_to_end(&mut buffer)?;
    debug!(
        "[BATTLE-CLASS]  SetProfile (0xd) from {}: raw body {:x?}",
        sender, buffer
    );

    if buffer.len() < 4 {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "SetProfile from {} had a {}-byte body (expected >=4)",
                sender,
                buffer.len()
            ),
        ));
    }
    let profile_id = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]);

    let (applied, old_active, new_wield) = game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |_, _, mut characters_write, _| {
                let Some(character_write_handle) =
                    characters_write.get_mut(&player_guid(sender))
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Unknown player {} tried to switch battle class", sender),
                    ));
                };

                let CharacterType::Player(player) =
                    &mut character_write_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Non-player {} tried to switch battle class", sender),
                    ));
                };

                let old_active = player.active_battle_class;
                if player.battle_classes.contains_key(&profile_id) {
                    player.active_battle_class = profile_id;

                    let new_wield = player
                        .battle_classes
                        .get(&profile_id)
                        .map(|bc| {
                            let primary = wield_type_from_slot(
                                &bc.items,
                                EquipmentSlot::PrimaryWeapon,
                                game_server,
                            );
                            let secondary = wield_type_from_slot(
                                &bc.items,
                                EquipmentSlot::SecondaryWeapon,
                                game_server,
                            );
                            match (primary, secondary) {
                                (WieldType::SingleSaber, WieldType::None) => WieldType::SingleSaber,
                                (WieldType::SingleSaber, WieldType::SingleSaber) => {
                                    WieldType::DualSaber
                                }
                                (WieldType::SinglePistol, WieldType::None) => WieldType::SinglePistol,
                                (WieldType::SinglePistol, WieldType::SinglePistol) => {
                                    WieldType::DualPistol
                                }
                                (WieldType::None, _) => secondary,
                                _ => primary,
                            }
                        })
                        .unwrap_or(WieldType::None);
                    character_write_handle.set_brandished_wield_type(new_wield);
                    Ok((true, old_active, new_wield))
                } else {
                    debug!(
                        "[BATTLE-CLASS]  Player {} requested switch to class {} not in owned set {:?} - ignoring",
                        sender,
                        profile_id,
                        player.battle_classes.keys().collect::<Vec<_>>()
                    );
                    Ok((false, old_active, WieldType::None))
                }
            },
        })?;

    if applied {
        if old_active != profile_id {
            if let Some(player_repos) = game_server.player_repositories() {
                let rt = &*crate::DB_RUNTIME;
                let target_has_gear = rt
                    .block_on(
                        player_repos
                            .battle_class_items
                            .get_by_player_and_class(player_guid(sender), profile_id as i32),
                    )
                    .map(|rows| !rows.is_empty())
                    .unwrap_or(true);
                if !target_has_gear {
                    match rt.block_on(
                        player_repos
                            .battle_class_items
                            .get_by_player_and_class(player_guid(sender), old_active as i32),
                    ) {
                        Ok(source_gear) if !source_gear.is_empty() => {
                            for item in &source_gear {
                                if let Err(e) =
                                    rt.block_on(player_repos.battle_class_items.upsert_equipment(
                                        player_guid(sender),
                                        profile_id as i32,
                                        item.equipment_slot,
                                        item.item_guid,
                                        item.category,
                                    ))
                                {
                                    debug!(
                                        "[BATTLE-CLASS] gear-seed slot {} failed for class {}: {}",
                                        item.equipment_slot, profile_id, e
                                    );
                                }
                            }
                            info!(
                                "[BATTLE-CLASS]  Seeded class {} loadout from current class {} ({} slots)",
                                profile_id,
                                old_active,
                                source_gear.len()
                            );
                        }
                        _ => {}
                    }
                }
            }
        }

        if let Some(player_repos) = game_server.player_repositories() {
            let rt = &*crate::DB_RUNTIME;
            match rt.block_on(
                player_repos
                    .player
                    .update_active_battle_class(player_guid(sender), profile_id as i32),
            ) {
                Ok(()) => info!(
                    "[BATTLE-CLASS]  Player {} switched active battle class to {}",
                    sender, profile_id
                ),
                Err(e) => debug!(
                    "[BATTLE-CLASS]  Failed to persist active battle class {} for {}: {}",
                    profile_id, sender, e
                ),
            }
        } else {
            debug!(
                "[BATTLE-CLASS] (no DB) active battle class {} for {} not persisted",
                profile_id, sender
            );
        }

        if let Some(battle_class) =
            build_battle_class_for_switch(profile_id, player_guid(sender), game_server)
        {
            let attachments =
                super::login::attachments_for_battle_class(&battle_class, game_server);

            let apl = GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: GamePacket::serialize(&AddProfileAbilitySetApl {
                    battle_class: battle_class.clone(),
                }),
            });

            let weapon_slot_pkt = battle_class
                .items
                .get(&crate::game_server::packets::item::EquipmentSlot::PrimaryWeapon)
                .and_then(|item| game_server.items().get(&item.guid))
                .map(|def| {
                    GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: GamePacket::serialize(
                            &crate::game_server::packets::client_update::UpdateActionBarSlot {
                                action_bar_type: 1,
                                slot_index: 0,
                                slot: super::login::weapon_action_bar_slot(def),
                            },
                        ),
                    })
                });

            let xp_refresh = GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: GamePacket::serialize(&UpdateProfileExperience {
                    profile_id,
                    level: battle_class.level,
                    xp_in_level: battle_class.xp_in_level,
                    total_xp: battle_class.total_xp,
                }),
            });
            let inner = GamePacket::serialize(&ActivateProfile {
                battle_class,
                attachments,
            });

            info!(
                "[BATTLE-CLASS]  ActivateProfile(0x15) inner {} bytes for class {}: {:02x?}",
                inner.len(),
                profile_id,
                &inner[..inner.len().min(80)]
            );
            let wrapped = TunneledPacket {
                unknown1: true,
                inner,
            };
            info!(
                "[BATTLE-CLASS]  Sent ActivateProfile confirm for class {} to {}",
                profile_id, sender
            );

            let mut packets = vec![apl, GamePacket::serialize(&wrapped)];
            if let Some(weapon_slot_pkt) = weapon_slot_pkt {
                packets.push(weapon_slot_pkt);
            }
            packets.push(xp_refresh);

            let nameplate_image = NameplateImage::from_battle_class_guid(profile_id);
            packets.push(GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: GamePacket::serialize(&NameplateImageId {
                    image_id: nameplate_image,
                    guid: player_guid(sender),
                }),
            }));
            info!(
                "[BATTLE-CLASS]  Sent NameplateImageId {:?} for class {} to {}",
                nameplate_image, profile_id, sender
            );

            packets.push(GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: UpdateWieldType {
                    guid: player_guid(sender),
                    wield_type: new_wield,
                },
            }));
            info!(
                "[BATTLE-CLASS]  Sent UpdateWieldType {:?} for class {} to {}",
                new_wield, profile_id, sender
            );
            return Ok(vec![Broadcast::Single(sender, packets)]);
        }
    }

    Ok(Vec::new())
}

fn process_set_profile_by_item(
    game_server: &GameServer,
    sender: u32,
    cursor: &mut Cursor<&[u8]>,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut buffer = Vec::new();
    cursor.read_to_end(&mut buffer)?;
    debug!(
        "[BATTLE-CLASS]  SetProfileByItemDefinitionId from {}: raw body {:x?}",
        sender, buffer
    );
    if buffer.len() < 4 {
        return Ok(Vec::new());
    }
    let item_definition_id = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]);

    let Some(profile_id) = profile_for_unlock_sku(item_definition_id) else {
        debug!(
            "[BATTLE-CLASS] item {} is not a class-unlock SKU - ignoring",
            item_definition_id
        );
        return Ok(Vec::new());
    };

    if grant_battle_class(player_guid(sender), profile_id, game_server) {
        info!(
            "[BATTLE-CLASS]  Granted battle class {} to player {} (via item {})",
            profile_id, sender, item_definition_id
        );
        let profiles_status = build_owned_profiles_status_packet(player_guid(sender), game_server);
        let mut grant_packets = vec![profiles_status];
        if let Some(start_script) = super::login::battle_class_start_script(profile_id) {
            grant_packets.push(GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: crate::game_server::packets::ui::ExecuteScriptWithStringParams {
                    script_name: start_script.to_string(),
                    params: vec![],
                },
            }));
        }
        return Ok(vec![Broadcast::Single(sender, grant_packets)]);
    }

    Ok(Vec::new())
}
