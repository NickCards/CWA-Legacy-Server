use std::{collections::BTreeMap, fs::File, io::Cursor, iter, path::Path};

use byteorder::{LittleEndian, ReadBytesExt};
use packet_serialize::DeserializePacket;
use parking_lot::RwLockWriteGuard;
use serde::{de::IgnoredAny, Deserialize};

use crate::{
    debug,
    game_server::{
        packets::{
            client_update::{EquipItem, UnequipItem, UpdateActionBarSlot, UpdateCredits},
            inventory::{
                EquipCustomization, EquipGuid, InventoryOpCode, PreviewCustomization, UnequipSlot,
            },
            item::{Attachment, EquipmentSlot, ItemDefinition, WieldType},
            player_data::EquippedItem,
            player_update::{
                Customization, CustomizationSlot, InitCustomizations, UpdateCustomizations,
                UpdateEquippedItem, UpdateWieldType,
            },
            tunnel::TunneledPacket,
            ui::ExecuteScriptWithStringParams,
            GamePacket,
        },
        Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
    info, ConfigError,
};

use super::{
    character::{
        Character, CharacterLocationIndex, CharacterMatchmakingGroupIndex, CharacterNameIndex,
        CharacterSquadIndex, CharacterSynchronizationIndex, CharacterType, Chunk,
    },
    guid::{GuidTableIndexer, IndexedGuid},
    lock_enforcer::CharacterLockRequest,
    unique_guid::player_guid,
    zone::ZoneInstance,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultSaber {
    #[serde(default)]
    pub comment: IgnoredAny,
    hilt_item_guid: u32,
    shape_item_guid: u32,
    color_item_guid: u32,
}

pub fn load_default_sabers(config_dir: &Path) -> Result<BTreeMap<u32, DefaultSaber>, ConfigError> {
    let mut file = File::open(config_dir.join("default_sabers.yaml"))?;
    let default_sabers: Vec<DefaultSaber> = serde_yaml::from_reader(&mut file)?;
    Ok(default_sabers
        .into_iter()
        .map(|saber| (saber.hilt_item_guid, saber))
        .collect())
}

pub fn load_customizations(config_dir: &Path) -> Result<BTreeMap<u32, Customization>, ConfigError> {
    let mut file = File::open(config_dir.join("customizations.yaml"))?;
    let customizations: Vec<Customization> = serde_yaml::from_reader(&mut file)?;
    Ok(customizations
        .into_iter()
        .map(|customization: Customization| (customization.guid, customization))
        .collect())
}

pub fn load_customization_item_mappings(
    config_dir: &Path,
) -> Result<BTreeMap<u32, Vec<u32>>, ConfigError> {
    let mut file = File::open(config_dir.join("customization_item_mappings.yaml"))?;
    Ok(serde_yaml::from_reader(&mut file)?)
}

pub fn process_inventory_packet(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u16::<LittleEndian>()?;
    debug!(
        "[INVENTORY]  Received inventory packet: opcode=0x{:02x} ({}) from sender {}",
        raw_op_code, raw_op_code, sender
    );

    match InventoryOpCode::try_from(raw_op_code) {
        Ok(op_code) => match op_code {
            InventoryOpCode::UnequipSlot => {
                debug!("[INVENTORY]  Processing UnequipSlot");
                process_unequip_slot(game_server, cursor, sender)
            }
            InventoryOpCode::EquipGuid => {
                debug!("[INVENTORY]  Processing EquipGuid");
                process_equip_guid(game_server, cursor, sender)
            }
            InventoryOpCode::EquipSaber => {
                debug!("[INVENTORY]  Processing EquipSaber");
                process_equip_saber(game_server, cursor, sender)
            }
            InventoryOpCode::PreviewCustomization => {
                debug!("[INVENTORY]  Processing PreviewCustomization");
                process_preview_customization(game_server, cursor, sender)
            }
            InventoryOpCode::EquipCustomization => {
                debug!("[INVENTORY]  Processing EquipCustomization");
                process_equip_customization(game_server, cursor, sender)
            }
        },
        Err(_) => Err(ProcessPacketError::new(
            ProcessPacketErrorType::UnknownOpCode,
            format!("Unknown inventory packet: {}, {:x?}", raw_op_code, cursor),
        )),
    }
}

pub fn wield_type_from_slot(
    items: &BTreeMap<EquipmentSlot, EquippedItem>,
    slot: EquipmentSlot,
    game_server: &GameServer,
) -> WieldType {
    item_def_from_slot(items, slot, game_server)
        .and_then(|item_def| {
            game_server
                .item_classes()
                .definitions
                .get(&item_def.item_class)
        })
        .map(|item_class| item_class.wield_type)
        .unwrap_or(WieldType::None)
}

pub fn wield_type_from_slot_guid(
    items: &BTreeMap<EquipmentSlot, u32>,
    slot: EquipmentSlot,
    game_server: &GameServer,
) -> WieldType {
    items
        .get(&slot)
        .and_then(|item_guid| game_server.items().get(item_guid))
        .and_then(|item_def| {
            game_server
                .item_classes()
                .definitions
                .get(&item_def.item_class)
        })
        .map(|item_class| item_class.wield_type)
        .unwrap_or(WieldType::None)
}

pub fn wield_type_from_item_guids(
    items: &BTreeMap<EquipmentSlot, u32>,
    game_server: &GameServer,
) -> WieldType {
    let primary_wield_type =
        wield_type_from_slot_guid(items, EquipmentSlot::PrimaryWeapon, game_server);
    let secondary_wield_type =
        wield_type_from_slot_guid(items, EquipmentSlot::SecondaryWeapon, game_server);
    match (primary_wield_type, secondary_wield_type) {
        (WieldType::SingleSaber, WieldType::None) => WieldType::SingleSaber,
        (WieldType::SingleSaber, WieldType::SingleSaber) => WieldType::DualSaber,
        (WieldType::SinglePistol, WieldType::None) => WieldType::SinglePistol,
        (WieldType::SinglePistol, WieldType::SinglePistol) => WieldType::DualPistol,
        (WieldType::None, _) => secondary_wield_type,
        _ => primary_wield_type,
    }
}

pub fn player_has_saber_equipped(
    items: &BTreeMap<EquipmentSlot, u32>,
    game_server: &GameServer,
) -> bool {
    let wield_type = wield_type_from_slot_guid(items, EquipmentSlot::PrimaryWeapon, game_server);
    matches!(
        wield_type,
        WieldType::SingleSaber
            | WieldType::DualSaber
            | WieldType::StaffSaber
            | WieldType::ReverseSingleSaber
    )
}

pub fn attachments_from_item_guids(
    equipped_items: &BTreeMap<EquipmentSlot, u32>,
    item_definitions: &BTreeMap<u32, ItemDefinition>,
) -> Vec<Attachment> {
    equipped_items
        .iter()
        .filter_map(|(slot, item_guid)| {
            let tint_override = match slot {
                EquipmentSlot::PrimarySaberShape => equipped_items
                    .get(&EquipmentSlot::PrimarySaberColor)
                    .and_then(|item_guid| item_definitions.get(item_guid))
                    .map(|item_def| item_def.tint),
                EquipmentSlot::SecondarySaberShape => equipped_items
                    .get(&EquipmentSlot::SecondarySaberColor)
                    .and_then(|item_guid| item_definitions.get(item_guid))
                    .map(|item_def| item_def.tint),
                _ => None,
            };

            item_definitions
                .get(item_guid)
                .map(|item_definition| Attachment {
                    model_name: item_definition.model_name.clone(),
                    texture_alias: item_definition.texture_alias.clone(),
                    tint_alias: item_definition.tint_alias.clone(),
                    tint: tint_override.unwrap_or(item_definition.tint),
                    composite_effect: item_definition.composite_effect,
                    slot: *slot,
                })
        })
        .collect()
}

pub fn customizations_from_guids(
    applied_customizations: impl Iterator<Item = u32>,
    customizations: &BTreeMap<u32, Customization>,
) -> Vec<Customization> {
    let mut result = Vec::new();

    for customization_guid in applied_customizations {
        let Some(customization) = customizations.get(&customization_guid) else {
            debug!(
                "Skipped adding unknown customization {}",
                customization_guid
            );
            continue;
        };

        result.push(customization.clone());
    }

    result
}

pub fn customizations_from_item_guids(
    sender: u32,
    applied_customization_item_guids: impl Iterator<Item = u32>,
    customizations: &BTreeMap<u32, Customization>,
    customization_item_mappings: &BTreeMap<u32, Vec<u32>>,
) -> Result<Vec<Customization>, ProcessPacketError> {
    let mut result = Vec::new();

    for customization_item_guid in applied_customization_item_guids {
        let is_direct_species_change =
            customization_item_guid >= 180000 && customization_item_guid <= 180012;

        let Some(customizations_for_item) =
            customization_item_mappings.get(&customization_item_guid)
        else {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!(
                    "Player {} tried to use unknown customization item guid {}",
                    sender, customization_item_guid
                ),
            ));
        };

        for customization_guid in customizations_for_item {
            let Some(customization) = customizations.get(customization_guid) else {
                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Player {} tried to use unknown customization {}",
                        sender, customization_guid
                    ),
                ));
            };

            if customization.customization_slot == CustomizationSlot::BodyModel
                && !is_direct_species_change
            {
                debug!("[CUSTOMIZATION]  Skipping BodyModel {} (not a direct species change, item={})",
                      customization.guid, customization_item_guid);
                continue;
            }

            result.push(customization.clone());

            if customization.customization_slot == CustomizationSlot::BodyModel
                && is_direct_species_change
            {
                let body_model_guid = customization.guid;

                if body_model_guid >= 180000 && body_model_guid <= 180012 {
                    let head_model_guid = body_model_guid - 70000;
                    if let Some(head_customization) = customizations.get(&head_model_guid) {
                        debug!("[CUSTOMIZATION]  Auto-including HeadModel {} for BodyModel {} (direct species change)",
                              head_model_guid, body_model_guid);
                        result.push(head_customization.clone());
                    } else {
                        debug!(
                            "[CUSTOMIZATION]  HeadModel {} not found for BodyModel {}",
                            head_model_guid, body_model_guid
                        );
                    }
                }
            }
        }
    }

    Ok(result)
}

pub fn process_unequip_slot(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let unequip_slot: UnequipSlot = DeserializePacket::deserialize(cursor)?;
    game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |characters_table_read_handle, _, mut characters_write, _| {
                let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender)) else {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Unknown player {} tried to unequip slot", sender)));
                };

                let mut brandished_wield_type = None;
                let CharacterType::Player(ref mut player_data) = character_write_handle.stats.character_type else {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Non-player character {} tried to unequip slot", sender)));
                };

                let possible_battle_class = player_data.battle_classes.get_mut(&unequip_slot.battle_class);

                let Some(battle_class) = possible_battle_class else {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to unequip slot in battle class {} that they don't own", sender, unequip_slot.battle_class)));
                };

                let removed_item = battle_class.items.remove(&unequip_slot.slot);

                if let Some(player_repos) = game_server.player_repositories() {
                    let player_guid_val = player_guid(sender);
                    let slot_id = unequip_slot.slot as u32 as i32;
                    let battle_class_id = unequip_slot.battle_class;

                    if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                        rt.block_on(async {

                            if let Err(e) = player_repos.battle_class_items.remove_equipment(
                                player_guid_val,
                                battle_class_id as i32,
                                slot_id
                            ).await {
                                info!("Failed to persist unequip change to database: {}", e);
                            }

                            if let Some(removed_equipment) = &removed_item {
                                if let Err(e) = player_repos.battle_class_items.update_inventory_equipped_status(
                                    player_guid_val,
                                    removed_equipment.guid,
                                    false
                                ).await {
                                    info!("Failed to update inventory unequipped status: {}", e);
                                }
                            }
                        });
                    }
                }

                if unequip_slot.slot.is_weapon() {
                    brandished_wield_type = Some(wield_type_from_slot(&battle_class.items, EquipmentSlot::PrimaryWeapon, game_server));
                }

                let mut broadcasts = vec![
                    Broadcast::Single(sender, vec![
                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: UnequipItem {
                                slot: unequip_slot.slot,
                                battle_class: unequip_slot.battle_class
                            }
                        })
                    ])
                ];

                let mut all_player_packets = Vec::new();
                if let Some(wield_type) = brandished_wield_type {
                    character_write_handle.set_brandished_wield_type(wield_type);

                    all_player_packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: UpdateWieldType {
                            guid: player_guid(sender),
                            wield_type,
                        }
                    }));
                }

                all_player_packets.push(
                    GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: UpdateEquippedItem {
                            guid: player_guid(sender),
                            item_guid: 0,
                            item: Attachment {
                                model_name: "".to_string(),
                                texture_alias: "".to_string(),
                                tint_alias: "".to_string(),
                                tint: 0,
                                composite_effect: 0,
                                slot: unequip_slot.slot,
                            },
                            battle_class: unequip_slot.battle_class,
                            wield_type: character_write_handle.stats.wield_type()
                        }
                    })
                );

                let (_, instance_guid, chunk) = character_write_handle.index1();
                let all_players_nearby = ZoneInstance::all_players_nearby(chunk, instance_guid, characters_table_read_handle);
                broadcasts.push(Broadcast::Multi(all_players_nearby, all_player_packets));

                Ok(broadcasts)
            }
        })
}

pub fn process_equip_guid(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut equip_guid: EquipGuid = DeserializePacket::deserialize(cursor)?;

    if let Some(item_def) = game_server.items().get(&equip_guid.item_guid) {
        equip_guid.slot = item_def.slot;
        debug!(
            "Using item definition slot {:?} for item {}",
            item_def.slot, equip_guid.item_guid
        );
    }

    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |characters_table_read_handle, _, mut characters_write, _| {
                equip_item_in_slot(
                    sender,
                    &equip_guid,
                    characters_table_read_handle,
                    &mut characters_write,
                    game_server,
                    None,
                )
                .map(|(mut broadcasts, _)| {

                    if equip_guid.slot == EquipmentSlot::PrimaryWeapon {
                        if let Some(def) = game_server.items().get(&equip_guid.item_guid) {
                            broadcasts.push(Broadcast::Single(
                                sender,
                                vec![GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: UpdateActionBarSlot {
                                        action_bar_type: 1,
                                        slot_index: 0,
                                        slot: crate::game_server::handlers::login::weapon_action_bar_slot(def),
                                    },
                                })],
                            ));
                            info!(
                                "[HOTBAR] live equip: weapon {} -> Weapon bar slot 0 (icon {} name {})",
                                equip_guid.item_guid, def.icon_set_id, def.name_id
                            );
                        }
                    }

                    if equip_guid.slot.is_saber() {
                        if let Some(character_write_handle) =
                            characters_write.get(&player_guid(sender))
                        {
                            if let CharacterType::Player(player) =
                                &character_write_handle.stats.character_type
                            {
                                if let Some(battle_class) =
                                    player.battle_classes.get(&player.active_battle_class)
                                {
                                    let (_, instance_guid, chunk) = character_write_handle.index1();
                                    broadcasts.append(&mut update_saber_tints(
                                        sender,
                                        characters_table_read_handle,
                                        instance_guid,
                                        chunk,
                                        &battle_class.items,
                                        player.active_battle_class,
                                        character_write_handle.stats.wield_type(),
                                        game_server,
                                    ));
                                }
                            }
                        }
                    }

                    broadcasts
                })
            },
        })
}

fn process_equip_saber(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let mut equip_guid: EquipGuid = DeserializePacket::deserialize(cursor)?;

    if let Some(item_def) = game_server.items().get(&equip_guid.item_guid) {
        equip_guid.slot = item_def.slot;
        debug!(
            "Using item definition slot {:?} for saber item {}",
            item_def.slot, equip_guid.item_guid
        );
    }

    let (shape_slot, color_slot) = match &equip_guid.slot {
        EquipmentSlot::PrimaryWeapon => (
            EquipmentSlot::PrimarySaberShape,
            EquipmentSlot::PrimarySaberColor,
        ),
        EquipmentSlot::SecondaryWeapon => (
            EquipmentSlot::SecondarySaberShape,
            EquipmentSlot::SecondarySaberColor,
        ),
        _ => {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!(
                    "Player {} tried to equip saber in slot {:?}",
                    sender, equip_guid.slot
                ),
            ));
        }
    };

    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |characters_table_read_handle, _, mut characters_write, _| {
                let mut broadcasts = Vec::new();
                let Some(saber) = game_server.default_sabers().get(&equip_guid.item_guid) else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Player {} tried to equip unknown saber {}",
                            sender, equip_guid.item_guid
                        ),
                    ));
                };

                broadcasts.append(
                    &mut equip_item_in_slot(
                        sender,
                        &equip_guid,
                        characters_table_read_handle,
                        &mut characters_write,
                        game_server,
                        None,
                    )?
                    .0,
                );

                let (mut color_broadcasts, tint) = equip_item_in_slot(
                    sender,
                    &EquipGuid {
                        item_guid: saber.color_item_guid,
                        battle_class: equip_guid.battle_class,
                        slot: color_slot,
                    },
                    characters_table_read_handle,
                    &mut characters_write,
                    game_server,
                    None,
                )?;
                broadcasts.append(&mut color_broadcasts);

                broadcasts.append(
                    &mut equip_item_in_slot(
                        sender,
                        &EquipGuid {
                            item_guid: saber.shape_item_guid,
                            battle_class: equip_guid.battle_class,
                            slot: shape_slot,
                        },
                        characters_table_read_handle,
                        &mut characters_write,
                        game_server,
                        Some(tint),
                    )?
                    .0,
                );

                if equip_guid.slot == EquipmentSlot::PrimaryWeapon {
                    if let Some(def) = game_server.items().get(&equip_guid.item_guid) {
                        broadcasts.push(Broadcast::Single(
                            sender,
                            vec![GamePacket::serialize(&TunneledPacket {
                                unknown1: true,
                                inner: UpdateActionBarSlot {
                                    action_bar_type: 1,
                                    slot_index: 0,
                                    slot: crate::game_server::handlers::login::weapon_action_bar_slot(def),
                                },
                            })],
                        ));
                        info!(
                            "[HOTBAR] live equip (saber): weapon {} -> Weapon bar slot 0 (icon {} name {})",
                            equip_guid.item_guid, def.icon_set_id, def.name_id
                        );
                    }
                }

                Ok(broadcasts)
            },
        })
}

fn process_preview_customization(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let preview_customization: PreviewCustomization = DeserializePacket::deserialize(cursor)?;
    Ok(vec![Broadcast::Single(
        sender,
        vec![GamePacket::serialize(&TunneledPacket {
            unknown1: true,
            inner: UpdateCustomizations {
                guid: player_guid(sender),
                is_preview: true,
                customizations: customizations_from_item_guids(
                    sender,
                    iter::once(preview_customization.item_guid),
                    game_server.customizations(),
                    game_server.customization_item_mappings(),
                )?,
            },
        })],
    )])
}

fn process_equip_customization(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    debug!(
        "[CUSTOMIZATION]  process_equip_customization called for sender {}",
        sender
    );

    let equip_customization: EquipCustomization = DeserializePacket::deserialize(cursor)?;
    debug!(
        "[CUSTOMIZATION]  Received EquipCustomization: item_guid={}",
        equip_customization.item_guid
    );

    let result = game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |characters_table_read_handle, _, mut characters_write, _| {
                let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender)) else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Unknown player {} tried to equip customization", sender),
                    ));
                };

                let CharacterType::Player(player) =
                    &mut character_write_handle.stats.character_type else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Non-player character {} tried to equip customization",
                            sender
                        ),
                    ));
                };

                let cost = if let Some(cost_entry) =
                    game_server.costs().get(&equip_customization.item_guid)
                {
                    if player.member {
                        cost_entry.members
                    } else {
                        cost_entry.base
                    }
                } else {
                    0
                };

                debug!("[CUSTOMIZATION]  Cost for item {}: {} credits (player has {})",
                      equip_customization.item_guid, cost, player.credits);

                if cost > player.credits {
                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} tried to purchase customization {} for {} but only has {} credits", sender, equip_customization.item_guid, cost, player.credits)));
                }
                player.credits -= cost;
                let new_credits = player.credits;
                debug!("[CUSTOMIZATION]  Credits deducted. New balance: {}", new_credits);

                let customizations_to_apply = customizations_from_item_guids(
                    sender,
                    iter::once(equip_customization.item_guid),
                    game_server.customizations(),
                    game_server.customization_item_mappings(),
                )?;

                debug!("[CUSTOMIZATION]  Found {} customizations to apply", customizations_to_apply.len());
                for c in &customizations_to_apply {
                    debug!("[CUSTOMIZATION]   - Slot: {:?}, Guid: {}, Param1: {}, Param2: {}",
                          c.customization_slot, c.guid, c.customization_param1, c.customization_param2);
                }

                for customization in &customizations_to_apply {
                    player
                        .customizations
                        .insert(customization.customization_slot, customization.guid);
                }

                debug!("[CUSTOMIZATION]  Attempting to persist to database...");
                if let Some(player_repos) = game_server.player_repositories() {
                    let player_guid_val = player_guid(sender);
                    debug!("[CUSTOMIZATION]  player_repositories available for player_guid {}", player_guid_val);

                    let customizations_for_db = customizations_to_apply.clone();
                    debug!("[CUSTOMIZATION]  Cloned {} customizations for DB update", customizations_for_db.len());

                    if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                        debug!("[CUSTOMIZATION]  Tokio runtime created, executing DB updates...");
                        rt.block_on(async {
                            for customization in &customizations_for_db {
                                debug!("[CUSTOMIZATION]  Updating slot {:?} in database...", customization.customization_slot);
                                let result = match customization.customization_slot {
                                    CustomizationSlot::HeadModel => {
                                        player_repos.appearance.update_head_model(
                                            player_guid_val,
                                            &customization.customization_param1,
                                            customization.guid as i32,
                                        ).await
                                    }
                                    CustomizationSlot::HairStyle => {
                                        player_repos.appearance.update_hair_style(
                                            player_guid_val,
                                            &customization.customization_param1,
                                            customization.guid as i32,
                                        ).await
                                    }
                                    CustomizationSlot::SkinTone => {
                                        player_repos.appearance.update_skin_tone(
                                            player_guid_val,
                                            &customization.customization_param1,
                                            customization.guid as i32,
                                        ).await
                                    }
                                    CustomizationSlot::FacePattern => {
                                        player_repos.appearance.update_face_pattern(
                                            player_guid_val,
                                            &customization.customization_param1,
                                            customization.guid as i32,
                                        ).await
                                    }
                                    CustomizationSlot::BodyModel => {
                                        player_repos.appearance.update_body_model(
                                            player_guid_val,
                                            customization.customization_param2 as i32,
                                            customization.guid as i32,
                                        ).await
                                    }
                                    CustomizationSlot::HairColor => {
                                        player_repos.appearance.update_hair_color(
                                            player_guid_val,
                                            customization.customization_param2 as i32,
                                        ).await
                                    }
                                    CustomizationSlot::EyeColor => {
                                        player_repos.appearance.update_eye_color(
                                            player_guid_val,
                                            customization.customization_param2 as i32,
                                        ).await
                                    }
                                    CustomizationSlot::FacialHair => {
                                        player_repos.appearance.update_facial_hair(
                                            player_guid_val,
                                            &customization.customization_param1,
                                        ).await
                                    }
                                    CustomizationSlot::None => {
                                        debug!("[CUSTOMIZATION]  Skipping None slot");

                                        Ok(())
                                    }
                                };

                                if let Err(e) = result {
                                    info!("[CUSTOMIZATION]  Failed to persist customization {:?} to database: {}",
                                          customization.customization_slot, e);
                                } else {
                                    debug!("[CUSTOMIZATION]  Saved customization {:?} (guid: {}) to database for player {}",
                                          customization.customization_slot, customization.guid, player_guid_val);
                                }
                            }
                        });
                        debug!("[CUSTOMIZATION]  Database updates complete");
                    } else {
                        info!("[CUSTOMIZATION]  Failed to create tokio runtime");
                    }
                } else {
                    debug!("[CUSTOMIZATION]  No player_repositories available - running in YAML mode?");
                }

                let (_, instance_guid, chunk) = character_write_handle.index1();

                let all_nearby_players = ZoneInstance::all_players_nearby(
                    chunk,
                    instance_guid,
                    characters_table_read_handle,
                );

                Ok(vec![
                    Broadcast::Multi(
                        all_nearby_players,
                        vec![GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: UpdateCustomizations {
                                guid: player_guid(sender),
                                is_preview: false,
                                customizations: customizations_to_apply,
                            },
                        })],
                    ),
                    Broadcast::Single(
                        sender,
                        vec![
                            GamePacket::serialize(&TunneledPacket {
                                unknown1: true,
                                inner: UpdateCredits { new_credits },
                            }),

                            GamePacket::serialize(&TunneledPacket {
                                unknown1: true,
                                inner: ExecuteScriptWithStringParams {
                                    script_name:
                                        "CharacterWindowHandler.requestDataSourceUpdate"
                                            .to_string(),
                                    params: vec!["BaseClient.CustomizationItemDataSource"
                                        .to_string()],
                                },
                            }),
                        ],
                    ),
                ])
            },
        });

    crate::game_server::handlers::minigame::persist_player_credits(sender, game_server);

    result
}

fn item_def_from_slot<'a>(
    items: &BTreeMap<EquipmentSlot, EquippedItem>,
    slot: EquipmentSlot,
    game_server: &'a GameServer,
) -> Option<&'a ItemDefinition> {
    items
        .get(&slot)
        .and_then(|item_guid| game_server.items().get(&item_guid.guid))
}

pub fn update_saber_tints<'a>(
    sender: u32,
    characters_table_handle: &'a impl GuidTableIndexer<
        'a,
        u64,
        Character,
        CharacterLocationIndex,
        CharacterNameIndex,
        CharacterSquadIndex,
        CharacterMatchmakingGroupIndex,
        CharacterSynchronizationIndex,
    >,
    instance_guid: u64,
    chunk: Chunk,
    items: &BTreeMap<EquipmentSlot, EquippedItem>,
    battle_class: u32,
    wield_type: WieldType,
    game_server: &GameServer,
) -> Vec<Broadcast> {
    let mut sender_only_packets = Vec::new();
    let mut nearby_player_packets = Vec::new();

    if let Some(primary_shape_def) =
        item_def_from_slot(items, EquipmentSlot::PrimarySaberShape, game_server)
    {
        if let Some(primary_color_def) =
            item_def_from_slot(items, EquipmentSlot::PrimarySaberColor, game_server)
        {
            sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: EquipItem {
                    item_guid: primary_shape_def.guid,
                    attachment: Attachment {
                        model_name: primary_shape_def.model_name.clone(),
                        texture_alias: primary_shape_def.texture_alias.clone(),
                        tint_alias: primary_shape_def.tint_alias.clone(),
                        tint: primary_color_def.tint,
                        composite_effect: primary_shape_def.composite_effect,
                        slot: EquipmentSlot::PrimarySaberShape,
                    },
                    battle_class,
                    item_class: primary_shape_def.item_class,
                    equip: true,
                },
            }));
            nearby_player_packets.push(GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: UpdateEquippedItem {
                    guid: player_guid(sender),
                    item_guid: primary_shape_def.guid,
                    item: Attachment {
                        model_name: primary_shape_def.model_name.clone(),
                        texture_alias: primary_shape_def.texture_alias.clone(),
                        tint_alias: primary_shape_def.tint_alias.clone(),
                        tint: primary_color_def.tint,
                        composite_effect: primary_shape_def.composite_effect,
                        slot: EquipmentSlot::PrimarySaberShape,
                    },
                    battle_class,
                    wield_type,
                },
            }));
        }
    }

    if let Some(secondary_shape_def) =
        item_def_from_slot(items, EquipmentSlot::SecondarySaberShape, game_server)
    {
        if let Some(secondary_color_def) =
            item_def_from_slot(items, EquipmentSlot::SecondarySaberColor, game_server)
        {
            sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: EquipItem {
                    item_guid: secondary_shape_def.guid,
                    attachment: Attachment {
                        model_name: secondary_shape_def.model_name.clone(),
                        texture_alias: secondary_shape_def.texture_alias.clone(),
                        tint_alias: secondary_shape_def.tint_alias.clone(),
                        tint: secondary_color_def.tint,
                        composite_effect: secondary_shape_def.composite_effect,
                        slot: EquipmentSlot::SecondarySaberShape,
                    },
                    battle_class,
                    item_class: secondary_shape_def.item_class,
                    equip: true,
                },
            }));
            nearby_player_packets.push(GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: UpdateEquippedItem {
                    guid: player_guid(sender),
                    item_guid: secondary_shape_def.guid,
                    item: Attachment {
                        model_name: secondary_shape_def.model_name.clone(),
                        texture_alias: secondary_shape_def.texture_alias.clone(),
                        tint_alias: secondary_shape_def.tint_alias.clone(),
                        tint: secondary_color_def.tint,
                        composite_effect: secondary_shape_def.composite_effect,
                        slot: EquipmentSlot::SecondarySaberShape,
                    },
                    battle_class,
                    wield_type,
                },
            }));
        }
    }

    let other_players_nearby = ZoneInstance::other_players_nearby(
        Some(sender),
        chunk,
        instance_guid,
        characters_table_handle,
    );
    vec![
        Broadcast::Single(sender, sender_only_packets),
        Broadcast::Multi(other_players_nearby, nearby_player_packets),
    ]
}

fn equip_item_in_slot<'a>(
    sender: u32,
    equip_guid: &EquipGuid,
    characters_table_handle: &'a impl GuidTableIndexer<
        'a,
        u64,
        Character,
        CharacterLocationIndex,
        CharacterNameIndex,
        CharacterSquadIndex,
        CharacterMatchmakingGroupIndex,
        CharacterSynchronizationIndex,
    >,
    characters_write: &mut BTreeMap<u64, RwLockWriteGuard<Character>>,
    game_server: &GameServer,
    tint_override: Option<u32>,
) -> Result<(Vec<Broadcast>, u32), ProcessPacketError> {
    let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender)) else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!("Unknown player {} tried to equip item", sender),
        ));
    };

    let current_wield_type = character_write_handle.stats.wield_type();

    let mut brandished_wield_type = if equip_guid.slot.is_saber() {
        Some(character_write_handle.brandished_wield_type())
    } else {
        None
    };

    let CharacterType::Player(ref mut player_data) = character_write_handle.stats.character_type
    else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!("Non-player character {} tried to equip item", sender),
        ));
    };

    let is_saber_component = matches!(
        equip_guid.slot,
        EquipmentSlot::PrimarySaberShape
            | EquipmentSlot::PrimarySaberColor
            | EquipmentSlot::SecondarySaberShape
            | EquipmentSlot::SecondarySaberColor
    );

    if !is_saber_component && !player_data.inventory.contains(&equip_guid.item_guid) {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to equip item {} that they don't own",
                sender, equip_guid.item_guid
            ),
        ));
    }

    let Some(battle_class) = player_data.battle_classes.get_mut(&equip_guid.battle_class) else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to equip item in battle class {} that they don't own",
                sender, equip_guid.battle_class
            ),
        ));
    };

    if equip_guid.slot == EquipmentSlot::SecondaryWeapon
        && !battle_class
            .items
            .contains_key(&EquipmentSlot::PrimaryWeapon)
    {
        return Ok((Vec::new(), 0));
    }

    let Some(item_def) = game_server.items().get(&equip_guid.item_guid) else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to equip unknown item {}",
                sender, equip_guid.item_guid
            ),
        ));
    };

    let mut sender_only_packets = vec![GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: EquipItem {
            item_guid: equip_guid.item_guid,
            attachment: Attachment {
                model_name: item_def.model_name.clone(),
                texture_alias: item_def.texture_alias.clone(),
                tint_alias: item_def.tint_alias.clone(),
                tint: tint_override.unwrap_or(item_def.tint),
                composite_effect: item_def.composite_effect,
                slot: equip_guid.slot,
            },
            battle_class: equip_guid.battle_class,
            item_class: item_def.item_class,
            equip: true,
        },
    })];
    let mut other_player_packets = vec![GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: UpdateEquippedItem {
            guid: player_guid(sender),
            item_guid: equip_guid.item_guid,
            item: Attachment {
                model_name: item_def.model_name.clone(),
                texture_alias: item_def.texture_alias.clone(),
                tint_alias: item_def.tint_alias.clone(),
                tint: tint_override.unwrap_or(item_def.tint),
                composite_effect: item_def.composite_effect,
                slot: equip_guid.slot,
            },
            battle_class: equip_guid.battle_class,
            wield_type: current_wield_type,
        },
    })];

    if let Some(item_class) = game_server
        .item_classes()
        .definitions
        .get(&item_def.item_class)
    {
        if equip_guid.slot.is_weapon() {
            let other_weapon_slot = other_weapon_slot(equip_guid.slot);
            let other_wield_type =
                wield_type_from_slot(&battle_class.items, other_weapon_slot, game_server);
            if item_class.wield_type != other_wield_type {
                sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: UnequipItem {
                        slot: other_weapon_slot,
                        battle_class: equip_guid.battle_class,
                    },
                }));
                other_player_packets.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: UpdateEquippedItem {
                        guid: player_guid(sender),
                        item_guid: 0,
                        item: Attachment {
                            model_name: "".to_string(),
                            texture_alias: "".to_string(),
                            tint_alias: "".to_string(),
                            tint: 0,
                            composite_effect: 0,
                            slot: other_weapon_slot,
                        },
                        battle_class: equip_guid.battle_class,
                        wield_type: current_wield_type,
                    },
                }));
                battle_class.items.remove(&other_weapon_slot);
            }

            let is_secondary_equipped = battle_class
                .items
                .contains_key(&EquipmentSlot::SecondaryWeapon);
            let wield_type = match (
                equip_guid.slot,
                item_class.wield_type,
                is_secondary_equipped,
            ) {
                (EquipmentSlot::PrimaryWeapon, WieldType::SingleSaber, false) => {
                    WieldType::SingleSaber
                }
                (EquipmentSlot::PrimaryWeapon, WieldType::SinglePistol, false) => {
                    WieldType::SinglePistol
                }
                (EquipmentSlot::PrimaryWeapon, WieldType::SingleSaber, true) => {
                    WieldType::DualSaber
                }
                (EquipmentSlot::PrimaryWeapon, WieldType::SinglePistol, true) => {
                    WieldType::DualPistol
                }
                (EquipmentSlot::SecondaryWeapon, WieldType::SingleSaber, _) => WieldType::DualSaber,
                (EquipmentSlot::SecondaryWeapon, WieldType::SinglePistol, _) => {
                    WieldType::DualPistol
                }
                _ => item_class.wield_type,
            };
            brandished_wield_type = Some(wield_type);
        }
    }

    battle_class.items.insert(
        equip_guid.slot,
        EquippedItem {
            slot: equip_guid.slot,
            guid: equip_guid.item_guid,
            category: item_def.category,
        },
    );

    if let Some(player_repos) = game_server.player_repositories() {
        let player_guid_val = player_guid(sender);
        let slot_id = equip_guid.slot as u32 as i32;
        let battle_class_id = equip_guid.battle_class;
        let item_guid_val = equip_guid.item_guid;
        let category = item_def.category;

        if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
        {
            rt.block_on(async {
                if let Err(e) = player_repos
                    .battle_class_items
                    .upsert_equipment(
                        player_guid_val,
                        battle_class_id as i32,
                        slot_id,
                        item_guid_val,
                        category as i32,
                    )
                    .await
                {
                    info!("Failed to persist equipment change to database: {}", e);
                }

                if let Err(e) = player_repos
                    .battle_class_items
                    .update_inventory_equipped_status(player_guid_val, item_guid_val, true)
                    .await
                {
                    info!("Failed to update inventory equipped status: {}", e);
                }
            });
        }
    }

    let (_, instance_guid, chunk) = character_write_handle.index1();
    let mut nearby_players = ZoneInstance::other_players_nearby(
        Some(sender),
        chunk,
        instance_guid,
        characters_table_handle,
    );
    let mut broadcasts = vec![
        Broadcast::Single(sender, sender_only_packets),
        Broadcast::Multi(nearby_players.clone(), other_player_packets),
    ];

    if let Some(wield_type) = brandished_wield_type {
        character_write_handle.set_brandished_wield_type(wield_type);

        nearby_players.push(sender);
        broadcasts.push(Broadcast::Multi(
            nearby_players,
            vec![GamePacket::serialize(&TunneledPacket {
                unknown1: true,
                inner: UpdateWieldType {
                    guid: player_guid(sender),
                    wield_type,
                },
            })],
        ));
    }

    Ok((broadcasts, item_def.tint))
}

fn other_weapon_slot(slot: EquipmentSlot) -> EquipmentSlot {
    match slot {
        EquipmentSlot::PrimaryWeapon => EquipmentSlot::SecondaryWeapon,
        EquipmentSlot::SecondaryWeapon => EquipmentSlot::PrimaryWeapon,
        _ => EquipmentSlot::None,
    }
}
