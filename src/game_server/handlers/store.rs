use std::collections::BTreeMap;
use std::io::Cursor;
use std::iter;

use byteorder::{LittleEndian, ReadBytesExt};
use packet_serialize::DeserializePacket;

use crate::{
    debug,
    game_server::{
        packets::{
            client_update::{AddItems, AddItemsData, UpdateCredits},
            housing::NotifyHouseAddedData,
            item::{Item, ItemDefinition, MarketData},
            player_update::{CustomizationSlot, UpdateCustomizations},
            store::{
                BuyCustomization, BuyItem, CoinStoreItemRecord, CoinStoreTransactionComplete,
                StoreOpCode,
            },
            tunnel::TunneledPacket,
            ui::ExecuteScriptWithStringParams,
            GamePacket,
        },
        Broadcast, GameServer, ProcessPacketError, ProcessPacketErrorType,
    },
    info, ConfigError,
};

use crate::game_server::packets::reference_data::ItemGroupDefinition;

use super::{
    character::CharacterType,
    guid::IndexedGuid,
    inventory::customizations_from_item_guids,
    lock_enforcer::CharacterLockRequest,
    reference_data::{
        build_owned_profiles_status_packet, grant_battle_class, profile_for_unlock_sku,
    },
    unique_guid::player_guid,
    zone::ZoneInstance,
};

use crate::database::repositories::{
    MarketplaceItemGroupRow, MarketplaceListing, MarketplaceTarget,
};
use crate::game_server::packets::store::{StoreItem, StoreItemList};

pub struct CostEntry {
    pub base: u32,
    pub members: u32,
}

const MOUNT_ITEM_GUID_BASE: u32 = 1_000_000;
const MOUNT_ITEM_GUID_RANGE: std::ops::RangeInclusive<u32> = 1_000_001..=1_000_999;

#[inline]
pub fn synthetic_mount_id_for(item_id: u32) -> Option<u32> {
    if MOUNT_ITEM_GUID_RANGE.contains(&item_id) {
        Some(item_id - MOUNT_ITEM_GUID_BASE)
    } else {
        None
    }
}

const PET_ITEM_GUID_BASE: u32 = 2_000_000;
const PET_ITEM_GUID_RANGE: std::ops::RangeInclusive<u32> = 2_000_001..=2_000_999;

#[inline]
pub fn synthetic_pet_id_for(item_id: u32) -> Option<u32> {
    if PET_ITEM_GUID_RANGE.contains(&item_id) {
        Some(item_id - PET_ITEM_GUID_BASE)
    } else {
        None
    }
}

impl From<&BTreeMap<u32, CostEntry>> for StoreItemList {
    fn from(costs: &BTreeMap<u32, CostEntry>) -> Self {
        let static_items: Vec<StoreItem> = costs
            .iter()
            .map(|(guid, cost_entry)| StoreItem {
                guid: *guid,
                unknown2: 0,
                unknown3: 0,
                unknown4: false,
                unknown5: false,
                unknown6: 0,
                unknown7: false,
                unknown8: false,
                base_cost: cost_entry.base,
                unknown10: 0,
                unknown11: 0,
                unknown12: 0,
                member_cost: cost_entry.members,
            })
            .collect();

        StoreItemList {
            static_items,
            dynamic_items: Vec::new(),
        }
    }
}

pub fn load_cost_map(
    items: &BTreeMap<u32, ItemDefinition>,
    _item_groups: &[ItemGroupDefinition],
    sale_groups: &std::collections::HashSet<u32>,
) -> Result<BTreeMap<u32, CostEntry>, ConfigError> {
    let mut result = BTreeMap::new();
    for (item_guid, item_def) in items {
        let members = if crate::database::repositories::card_assault::PACK_ITEM_IDS.contains(item_guid) {
            item_def.cost
        } else if sale_groups.contains(&item_def.category) {
            let discounted = (item_def.cost as f64 * 0.9 - 1.0).max(0.0);
            discounted as u32
        } else {
            (item_def.cost as f64 * 0.9) as u32
        };

        result.insert(
            *item_guid,
            CostEntry {
                base: item_def.cost,
                members,
            },
        );
    }

    Ok(result)
}

pub fn build_costs_from_marketplace(listings: &[MarketplaceListing]) -> BTreeMap<u32, CostEntry> {
    let mut result = BTreeMap::new();
    for listing in listings {
        if let MarketplaceTarget::Item(item_guid) = listing.target {
            let price = listing.effective_price();

            if result
                .insert(
                    item_guid,
                    CostEntry {
                        base: price,
                        members: price,
                    },
                )
                .is_some()
            {
                crate::debug!(
                    "[STORE]  Duplicate Marketplace listing for item_guid {} - keeping the first price ({})",
                    item_guid, price,
                );
            }
        }
    }
    result
}

pub fn process_store_packet(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let raw_op_code = cursor.read_u16::<LittleEndian>()?;
    debug!(
        "[STORE]  Received store packet: opcode=0x{:02x} ({}) from sender {}",
        raw_op_code, raw_op_code, sender
    );

    match StoreOpCode::try_from(raw_op_code) {
        Ok(op_code) => match op_code {
            StoreOpCode::ItemList => {
                debug!("[STORE]  ItemList request (not implemented)");
                Ok(Vec::new())
            }
            StoreOpCode::TransactionComplete => {
                debug!("[STORE]  TransactionComplete (sub-op 0x02) received from client - response sub-op, ignoring");
                Ok(Vec::new())
            }
            StoreOpCode::ItemDefinitionsReply => {
                debug!("[STORE]  ItemDefinitionsReply request (not implemented)");
                Ok(Vec::new())
            }
            StoreOpCode::BuyItem => {
                debug!("[STORE]  Processing BuyItem");
                process_buy_item(game_server, cursor, sender)
            }
            StoreOpCode::BuyCustomization => {
                debug!("[STORE]  Processing BuyCustomization");
                process_buy_customization(game_server, cursor, sender)
            }
        },
        Err(_) => {
            debug!(
                "[STORE]  Unknown store sub-opcode: 0x{:02x} ({})",
                raw_op_code, raw_op_code
            );
            Err(ProcessPacketError::new(
                ProcessPacketErrorType::UnknownOpCode,
                format!("Unknown store packet: {}, {:x?}", raw_op_code, cursor),
            ))
        }
    }
}

fn process_buy_customization(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    debug!(
        "[STORE/CUSTOMIZATION]  process_buy_customization called for sender {}",
        sender
    );

    let remaining = cursor.get_ref().len() - cursor.position() as usize;
    if remaining < 4 {
        debug!(
            "[STORE/CUSTOMIZATION]  No item_guid in packet ({} bytes remaining) - this is a customization state request",
            remaining
        );

        return process_customization_state_request(game_server, sender);
    }

    let buy_customization: BuyCustomization = DeserializePacket::deserialize(cursor)?;
    debug!(
        "[STORE/CUSTOMIZATION]  Received BuyCustomization: item_guid={}",
        buy_customization.item_guid
    );

    let result = game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |characters_table_read_handle, _, mut characters_write, _| {
                let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender))
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Unknown player {} tried to buy customization", sender),
                    ));
                };

                let CharacterType::Player(player) = &mut character_write_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Non-player character {} tried to buy customization",
                            sender
                        ),
                    ));
                };

                let customizations_to_apply = customizations_from_item_guids(
                    sender,
                    iter::once(buy_customization.item_guid),
                    game_server.customizations(),
                    game_server.customization_item_mappings(),
                )?;

                let is_unchanged = !customizations_to_apply.is_empty()
                    && customizations_to_apply.iter().all(|c| {
                        player.customizations.get(&c.customization_slot) == Some(&c.guid)
                    });

                let base_cost = if let Some(cost_entry) =
                    game_server.costs().get(&buy_customization.item_guid)
                {
                    if player.member {
                        cost_entry.members
                    } else {
                        cost_entry.base
                    }
                } else {
                    0
                };
                let cost = if is_unchanged { 0 } else { base_cost };

                debug!(
                    "[STORE/CUSTOMIZATION]  Cost for item {}: {} credits (base {}, unchanged={}, player has {})",
                    buy_customization.item_guid, cost, base_cost, is_unchanged, player.credits
                );

                if cost > player.credits {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Player {} tried to purchase customization {} for {} but only has {} credits",
                            sender, buy_customization.item_guid, cost, player.credits
                        ),
                    ));
                }
                player.credits -= cost;
                let new_credits = player.credits;
                debug!(
                    "[STORE/CUSTOMIZATION]  Credits deducted. New balance: {}",
                    new_credits
                );

                debug!(
                    "[STORE/CUSTOMIZATION]  Found {} customizations to apply",
                    customizations_to_apply.len()
                );
                for c in &customizations_to_apply {
                    debug!(
                        "[STORE/CUSTOMIZATION]   - Slot: {:?}, Guid: {}, Param1: {}, Param2: {}",
                        c.customization_slot, c.guid, c.customization_param1, c.customization_param2
                    );
                }

                for customization in &customizations_to_apply {
                    player
                        .customizations
                        .insert(customization.customization_slot, customization.guid);
        }

                debug!("[STORE/CUSTOMIZATION]  Attempting to persist to database...");
                if let Some(player_repos) = game_server.player_repositories() {
                    let player_guid_val = player_guid(sender);
                    debug!(
                        "[STORE/CUSTOMIZATION]  player_repositories available for player_guid {}",
                        player_guid_val
                    );

                    let customizations_for_db = customizations_to_apply.clone();
                    debug!(
                        "[STORE/CUSTOMIZATION]  Cloned {} customizations for DB update",
                        customizations_for_db.len()
                    );

                    if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                        debug!("[STORE/CUSTOMIZATION]  Tokio runtime created, executing DB updates...");
                        rt.block_on(async {
                            for customization in &customizations_for_db {
                                debug!(
                                    "[STORE/CUSTOMIZATION]  Updating slot {:?} in database...",
                                    customization.customization_slot
                                );
                                let result = match customization.customization_slot {
                                    CustomizationSlot::HeadModel => {
                                        player_repos
                                            .appearance
                                            .update_head_model(
                                                player_guid_val,
                                                &customization.customization_param1,
                                                customization.guid as i32,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::HairStyle => {
                                        player_repos
                                            .appearance
                                            .update_hair_style(
                                                player_guid_val,
                                                &customization.customization_param1,
                                                customization.guid as i32,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::SkinTone => {
                                        player_repos
                                            .appearance
                                            .update_skin_tone(
                                                player_guid_val,
                                                &customization.customization_param1,
                                                customization.guid as i32,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::FacePattern => {
                                        player_repos
                                            .appearance
                                            .update_face_pattern(
                                                player_guid_val,
                                                &customization.customization_param1,
                                                customization.guid as i32,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::BodyModel => {
                                        player_repos
                                            .appearance
                                            .update_body_model(
                                                player_guid_val,
                                                customization.customization_param2 as i32,
                                                customization.guid as i32,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::HairColor => {
                                        player_repos
                                            .appearance
                                            .update_hair_color(
                                                player_guid_val,
                                                customization.customization_param2 as i32,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::EyeColor => {
                                        player_repos
                                            .appearance
                                            .update_eye_color(
                                                player_guid_val,
                                                customization.customization_param2 as i32,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::FacialHair => {
                                        player_repos
                                            .appearance
                                            .update_facial_hair(
                                                player_guid_val,
                                                &customization.customization_param1,
                                            )
                                            .await
                                    }
                                    CustomizationSlot::None => {
                                        debug!("[STORE/CUSTOMIZATION]  Skipping None slot");
                                        Ok(())
                                    }
                                };

                                if let Err(e) = result {
                                    debug!(
                                        "[STORE/CUSTOMIZATION]  Failed to persist customization {:?} to database: {}",
                                        customization.customization_slot, e
                                    );
                                } else {
                                    debug!(
                                        "[STORE/CUSTOMIZATION]  Saved customization {:?} (guid: {}) to database for player {}",
                                        customization.customization_slot, customization.guid, player_guid_val
                                    );
                                }
                            }
                        });
                        debug!("[STORE/CUSTOMIZATION]  Database updates complete");
                    } else {
                        info!("[STORE/CUSTOMIZATION]  Failed to create tokio runtime");
                    }
                } else {
                    debug!("[STORE/CUSTOMIZATION]  No player_repositories available - running in YAML mode?");
                }

                let (_, instance_guid, chunk) = character_write_handle.index1();
                let nearby_players = ZoneInstance::all_players_nearby(
                    chunk,
                    instance_guid,
                    characters_table_read_handle,
                );

                Ok(vec![
                    Broadcast::Multi(
                        nearby_players,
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
                                    script_name: "CharacterWindowHandler.requestDataSourceUpdate"
                                        .to_string(),
                                    params: vec!["BaseClient.CustomizationItemDataSource".to_string()],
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

fn process_customization_state_request(
    game_server: &GameServer,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    debug!(
        "[STORE/CUSTOMIZATION]  Processing customization state request for sender {}",
        sender
    );

    game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![player_guid(sender)],
            write_guids: vec![],
            character_consumer: |_, characters_read, _, _| {
                let Some(character_read_handle) = characters_read.get(&player_guid(sender)) else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Unknown player {} requested customization state", sender),
                    ));
                };

                let CharacterType::Player(player) = &character_read_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
            format!(
                            "Non-player character {} requested customization state",
                            sender
            ),
        ));
    };

                let customizations = game_server.customizations();
                let mut current_customizations = Vec::new();

                debug!(
                    "[STORE/CUSTOMIZATION]  Player {} has {} customization slots set",
                    sender,
                    player.customizations.len()
                );

                for (slot, customization_guid) in &player.customizations {
                    if let Some(customization) = customizations.get(customization_guid) {
                        debug!(
                            "[STORE/CUSTOMIZATION]   - Slot: {:?}, Guid: {}, Param1: {}",
                            slot, customization_guid, customization.customization_param1
                        );
                        current_customizations.push(customization.clone());
                    } else {
                        debug!(
                            "[STORE/CUSTOMIZATION]   - Slot: {:?}, Guid: {} (not found in customizations table)",
                            slot, customization_guid
                        );
                    }
                }

                debug!(
                    "[STORE/CUSTOMIZATION]  Sending InitCustomizations with {} customizations",
                    current_customizations.len()
                );

                Ok(vec![Broadcast::Single(
                    sender,
                    vec![GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: UpdateCustomizations {
                            guid: player_guid(sender),
                            is_preview: false,
                            customizations: current_customizations,
                        },
                    })],
                )])
            },
    })
}

fn process_buy_item(
    game_server: &GameServer,
    cursor: &mut Cursor<&[u8]>,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let req: BuyItem = DeserializePacket::deserialize(cursor)?;
    let item_id = req.item_id as u32;
    let quantity = req.quantity.max(1);
    if crate::database::repositories::card_assault::PACK_ITEM_IDS.contains(&item_id) {
        return process_buy_card_assault_pack(game_server, sender, item_id, req.quantity);
    }
    debug!(
        "[STORE/BUY]  BuyItem from sender {}: item_id={} qty={} (unknown1={}, unknown2={})",
        sender, item_id, quantity, req.unknown1, req.unknown2
    );

    if let Some(group) = game_server
        .marketplace_item_groups_db()
        .iter()
        .find(|g| g.group_guid as u32 == item_id)
        .cloned()
    {
        debug!(
            "[STORE/BUY]  item_id {} is an Item Set ({} members) - routing to set-buy",
            item_id,
            group.members.len()
        );
        return process_buy_item_group(game_server, &group, sender);
    }

    let Some(listing) = game_server.marketplace_listings().iter().find(|l| {
        matches!(
            l.target,
            crate::database::repositories::MarketplaceTarget::Item(g) if g == item_id
        )
    }) else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to buy item {} that has no Marketplace listing",
                sender, item_id
            ),
        ));
    };

    if !listing.is_visible {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to buy hidden listing for item {}",
                sender, item_id
            ),
        ));
    }

    let unit_price = listing.effective_price();
    let total_cost = unit_price.checked_mul(quantity).ok_or_else(|| {
        ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Cost overflow buying item {} qty {} at {} each",
                item_id, quantity, unit_price
            ),
        )
    })?;

    let Some(item_def) = game_server.items().get(&item_id).cloned() else {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to buy item {} that has no ItemDefinition",
                sender, item_id
            ),
        ));
    };

    let result = game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |_, _, mut characters_write, _| {
                let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender))
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Unknown player {} tried to buy item", sender),
                    ));
                };

                let CharacterType::Player(player) = &mut character_write_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Non-player character {} tried to buy item", sender),
                    ));
                };

                if total_cost > player.credits {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Player {} tried to buy item {} for {} credits but only has {}",
                            sender, item_id, total_cost, player.credits
                        ),
                    ));
                }

                if let Some(mount_id) = synthetic_mount_id_for(item_id) {

                    if game_server.mounts().get(&mount_id).is_none() {
                        return Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Player {} tried to buy synthetic mount item {} (mount_id {}) with no catalog entry",
                                sender, item_id, mount_id
                            ),
                        ));
                    }

                    if let Some(player_repos) = game_server.player_repositories() {
                        if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                            let already_owns = rt.block_on(async {
                                player_repos
                                    .inventory
                                    .get_owned_item_ids(player_guid(sender))
                                    .await
                                    .map(|ids| ids.contains(&item_id))
                                    .unwrap_or(false)
                            });
                            if already_owns {
                                return Err(ProcessPacketError::new(
                                    ProcessPacketErrorType::ConstraintViolated,
                                    format!(
                                        "Player {} already owns mount_id {} (synthetic item {}) - refusing duplicate purchase",
                                        sender, mount_id, item_id
                                    ),
                                ));
                            }
                        }
                    }
                }

                if let Some(pet_id) = synthetic_pet_id_for(item_id) {
                    if game_server.pets().get(&pet_id).is_none() {
                        return Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Player {} tried to buy synthetic pet item {} (pet_id {}) with no catalog entry",
                                sender, item_id, pet_id
                            ),
                        ));
                    }

                    if let Some(player_repos) = game_server.player_repositories() {
                        if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                            let already_owns = rt.block_on(async {
                                player_repos
                                    .inventory
                                    .get_owned_item_ids(player_guid(sender))
                                    .await
                                    .map(|ids| ids.contains(&item_id))
                                    .unwrap_or(false)
                            });
                            if already_owns {
                                return Err(ProcessPacketError::new(
                                    ProcessPacketErrorType::ConstraintViolated,
                                    format!(
                                        "Player {} already owns pet_id {} (synthetic item {}) - refusing duplicate purchase",
                                        sender, pet_id, item_id
                                    ),
                                ));
                            }
                        }
                    }
                }

                if let Some(zone_template_guid) = lot_template_for_item(item_id) {
                    if let Some(player_repos) = game_server.player_repositories() {
                        let already_owns = crate::DB_RUNTIME.block_on(async {
                            player_repos
                                .houses
                                .get(player_guid(sender), zone_template_guid)
                                .await
                                .map(|o| o.is_some())
                                .unwrap_or(false)
                        });
                        if already_owns {
                            return Err(ProcessPacketError::new(
                                ProcessPacketErrorType::ConstraintViolated,
                                format!(
                                    "Player {} already owns lot template {} - refusing duplicate purchase",
                                    sender, zone_template_guid
                                ),
                            ));
                        }
                    }
                }

                player.credits -= total_cost;
                let new_credits = player.credits;
                debug!(
                    "[STORE/BUY]  Charged {} credits for item {} x {} (new balance: {})",
                    total_cost, item_id, quantity, new_credits
                );

                if let Some(zone_template_guid) = lot_template_for_item(item_id) {
                    let Some(player_repos) = game_server.player_repositories() else {
                        player.credits += total_cost;
                        return Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!("Cannot grant lot to player {}: no player repositories", sender),
                        ));
                    };

                    let grant = crate::DB_RUNTIME.block_on(async {
                        player_repos
                            .houses
                            .create_if_absent(player_guid(sender), zone_template_guid, None)
                            .await
                    });

                    if let Err(e) = grant {

                        player.credits += total_cost;
                        return Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Failed to grant lot template {} to player {}: {}",
                                zone_template_guid, sender, e
                            ),
                        ));
                    }

                    debug!(
                        "[STORE/BUY]  Granted lot (template {}) to player {} for {} credits",
                        zone_template_guid, sender, total_cost
                    );

                    return Ok(vec![Broadcast::Single(
                        sender,
                        vec![
                            GamePacket::serialize(&TunneledPacket {
                                unknown1: true,
                                inner: UpdateCredits { new_credits },
                            }),
                            build_coin_store_dismiss(item_id, quantity, item_id),
                            GamePacket::serialize(&TunneledPacket {
                                unknown1: true,
                                inner: NotifyHouseAddedData {
                                    house_type_id: item_id,
                                },
                            }),
                        ],
                    )]);
                }

                player.inventory.insert(item_id);

                if let Some(player_repos) = game_server.player_repositories() {
                    if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                        rt.block_on(async {

                            let persist = if item_def.max_stack_size > 1 {
                                player_repos
                                    .inventory
                                    .add_or_increment(
                                        player_guid(sender),
                                        item_id as i32,
                                        quantity as i32,
                                        item_id as u64,
                                    )
                                    .await
                                    .map(|_| ())
                            } else {
                                player_repos
                                    .inventory
                                    .add_item(
                                        player_guid(sender),
                                        item_id as i32,
                                        quantity as i32,
                                        item_id as u64,
                                    )
                                    .await
                            };
                            if let Err(e) = persist
                            {
                                debug!(
                                    "[STORE/BUY] Inventory update failed for player {} item {}: {}",
                                    sender, item_id, e
                                );
                            } else {
                                debug!(
                                    "[STORE/BUY] Added item {} x {} to inventory for player {}",
                                    item_id, quantity, sender
                                );
                            }
                        });
                    } else {
                        info!("[STORE/BUY] Failed to create runtime for inventory persistence");
                    }
                } else {
                    debug!("[STORE/BUY]  No player_repositories - inventory not persisted (YAML mode?)");
                }

                Ok(vec![Broadcast::Single(
                    sender,
                    vec![

                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: AddItems {
                                data: AddItemsData {
                                    item: Item {
                                        definition_id: item_id,
                                        tint: 0,
                                        guid: item_id,
                                        quantity,
                                        num_consumed: 0,
                                        last_use_time: 0,
                                        market_data: MarketData::None,
                                        unknown2: false,
                                    },
                                    definition: item_def,
                                },
                            },
                        }),

                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: UpdateCredits { new_credits },
                        }),

                        {

                            let inner_struct = CoinStoreTransactionComplete {
                                dispatcher_unknown: 0,
                                result: 1,
                                transaction_id: item_id,
                                item_record: CoinStoreItemRecord {
                                    transaction_type: 1,
                                    field_u64_a_lo: 0,
                                    field_u64_a_hi: 0,
                                    field_u32_b: 0,
                                    field_u64_c_lo: 0,
                                    field_u64_c_hi: 0,
                                    string_field_a: 0,
                                    string_field_b: 0,
                                    quantity,
                                    item_id,
                                    trailing_flag: 0,
                                },
                            };
                            let mut full_inner: Vec<u8> = GamePacket::serialize(&inner_struct);

                            assert_eq!(
                                full_inner.len(),
                                55,
                                "M9k: expected 55-byte serialization (2 outer + 53 body); got {}. Update the truncation.",
                                full_inner.len()
                            );

                            full_inner.truncate(53);

                            let pkt = TunneledPacket {
                                unknown1: true,
                                inner: full_inner,
                            };
                            let bytes = GamePacket::serialize(&pkt);

                            debug!(
                                "[STORE/BUY]  CoinStoreTransactionComplete (M9k 53-byte HACK) wire bytes ({} bytes): {}",
                                bytes.len(),
                                bytes.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ")
                            );
                            bytes
                        },

                        GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: ExecuteScriptWithStringParams {
                                script_name: "MerchantPurchasedOne".to_string(),
                                params: vec![item_id.to_string()],
                            },
                        }),
                    ],
                )])
            },
        });

    crate::game_server::handlers::minigame::persist_player_credits(sender, game_server);

    let mut result = result;
    if synthetic_mount_id_for(item_id).is_some() {
        if let Ok(broadcasts) = &mut result {
            if let Some(player_repos) = game_server.player_repositories() {
                if let Ok(rt) =
                    Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
                {
                    let owned_item_ids: Vec<u32> = rt
                        .block_on(
                            player_repos
                                .inventory
                                .get_owned_item_ids(player_guid(sender)),
                        )
                        .unwrap_or_default();
                    let owned_mounts = crate::game_server::handlers::mount::build_owned_mounts(
                        owned_item_ids.into_iter(),
                        game_server.mounts(),
                        player_guid(sender),
                    );
                    debug!(
                        "[STORE/BUY]  Pushing MountList refresh ({} mounts) to player {} after mount buy",
                        owned_mounts.len(),
                        sender
                    );
                    let mount_list_packet = GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: crate::game_server::packets::mount::MountList {
                            mounts: owned_mounts,
                        },
                    });

                    if let Some(Broadcast::Single(_, packets)) = broadcasts.first_mut() {
                        packets.push(mount_list_packet);
                    } else {
                        broadcasts.push(Broadcast::Single(sender, vec![mount_list_packet]));
                    }
                }
            }
        }
    }

    if synthetic_pet_id_for(item_id).is_some() {
        if let Ok(broadcasts) = &mut result {
            if let Some(player_repos) = game_server.player_repositories() {
                if let Ok(rt) =
                    Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
                {
                    let owned_item_ids: Vec<u32> = rt
                        .block_on(
                            player_repos
                                .inventory
                                .get_owned_item_ids(player_guid(sender)),
                        )
                        .unwrap_or_default();
                    let owned_pets = crate::game_server::handlers::pet::build_owned_pets(
                        owned_item_ids.into_iter(),
                        game_server.pets(),
                    );
                    debug!(
                        "[STORE/BUY]  Pushing PetList refresh ({} pets) to player {} after pet buy",
                        owned_pets.len(),
                        sender
                    );
                    let pet_list_packet = GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: crate::game_server::packets::pet::PetList { pets: owned_pets },
                    });
                    if let Some(Broadcast::Single(_, packets)) = broadcasts.first_mut() {
                        packets.push(pet_list_packet);
                    } else {
                        broadcasts.push(Broadcast::Single(sender, vec![pet_list_packet]));
                    }
                }
            }
        }
    }

    if let Some(profile_id) = profile_for_unlock_sku(item_id) {
        if let Ok(broadcasts) = &mut result {
            if grant_battle_class(player_guid(sender), profile_id, game_server) {
                info!(
                    "[STORE/BUY]  Granted battle class {} to player {} (bought unlock SKU {})",
                    profile_id, sender, item_id
                );
                let profiles_status =
                    build_owned_profiles_status_packet(player_guid(sender), game_server);
                let mut grant_packets = vec![profiles_status];

                if let Some(start_script) =
                    crate::game_server::handlers::login::battle_class_start_script(profile_id)
                {
                    grant_packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: ExecuteScriptWithStringParams {
                            script_name: start_script.to_string(),
                            params: vec![],
                        },
                    }));
                }
                if let Some(Broadcast::Single(_, packets)) = broadcasts.first_mut() {
                    packets.extend(grant_packets);
                } else {
                    broadcasts.push(Broadcast::Single(sender, grant_packets));
                }
            }
        }
    }

    result
}

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

static CARD_ASSAULT_PENDING_PURCHASES: LazyLock<Mutex<HashMap<u64, crate::database::repositories::card_assault::PurchasePackRequest>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn card_assault_purchase_pending(guid: u64) -> bool {
    CARD_ASSAULT_PENDING_PURCHASES.lock().unwrap().contains_key(&guid)
}

fn process_buy_card_assault_pack(
    game_server: &GameServer, sender: u32, item_id: u32, quantity: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    use crate::database::repositories::{card_assault::PurchasePackRequest, MarketplaceTarget};
    let reject = |message: &str| ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, message.to_string());
    if std::env::var("CWA_CARD_ASSAULT_ENABLED").as_deref() != Ok("1") {
        return Err(reject("Card Assault purchases are not enabled"));
    }
    if !(1..=100).contains(&quantity) { return Err(reject("Invalid Card Assault pack quantity")); }
    let listing = game_server.marketplace_listings().iter()
        .find(|l| l.target == MarketplaceTarget::Item(item_id) && l.is_visible)
        .ok_or_else(|| reject("Card Assault pack is not for sale"))?;
    let price = listing.effective_price();
    let total = price.checked_mul(quantity).ok_or_else(|| reject("Card Assault cost overflow"))?;
    let repos = game_server.player_repositories().ok_or_else(|| reject("Card Assault requires persistence"))?;
    game_server.lock_enforcer().read_characters(|_| CharacterLockRequest {
        read_guids: vec![], write_guids: vec![player_guid(sender)],
        character_consumer: |_, _, mut characters_write, _| {
            let handle = characters_write.get_mut(&player_guid(sender)).ok_or_else(|| reject("Unknown Card Assault buyer"))?;
            let CharacterType::Player(player) = &mut handle.stats.character_type else { return Err(reject("Invalid Card Assault buyer")); };
            crate::card_assault::redemption::settle(sender, player, game_server)?;
            let guid = player_guid(sender);
            let request = {
                let mut pending = CARD_ASSAULT_PENDING_PURCHASES.lock().unwrap();
                if let Some(prior) = pending.get(&guid) {
                    if prior.item_guid != item_id || prior.quantity != quantity {
                        return Err(reject("Resolve the pending Card Assault purchase before buying another pack"));
                    }
                    prior.clone()
                } else {
                    if total > player.credits { return Err(reject("Insufficient credits for Card Assault packs")); }
                    let request = PurchasePackRequest { purchase_id: uuid::Uuid::new_v4().to_string(),
                        item_guid: item_id, quantity, expected_unit_price: price, expected_credits: player.credits };
                    pending.insert(guid, request.clone());
                    request
                }
            };
            let result = crate::DB_RUNTIME.block_on(repos.card_assault.purchase(guid, &request));
            let result = match result {
                Ok(result) => result,
                Err(e) => {

                    if matches!(&e, crate::persistence::PersistenceError::Http {status, ..} if (400..500).contains(status)) {
                        CARD_ASSAULT_PENDING_PURCHASES.lock().unwrap().remove(&guid);
                    }
                    return Err(reject(&format!("Card Assault purchase failed: {e}")));
                }
            };
            player.credits = result.credits;
            crate::card_assault::collection_changed(player_guid(sender));
            CARD_ASSAULT_PENDING_PURCHASES.lock().unwrap().remove(&guid);

            Ok(vec![Broadcast::Single(sender, vec![
                GamePacket::serialize(&TunneledPacket { unknown1: true, inner: UpdateCredits { new_credits: result.credits } }),
                build_coin_store_dismiss(item_id, quantity, item_id),
            ])])
        },
    })
}

static SELECTED_ITEM_GROUP: LazyLock<Mutex<HashMap<u32, u32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static LAST_SET_BUY: LazyLock<Mutex<HashMap<u32, (u32, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn note_ui_button_for_set_selection(sender: u32, button_name: &str) {
    const PREFIX: &str = "Store_BuySelectedItemGroup_";
    if let Some(rest) = button_name.strip_prefix(PREFIX) {
        if let Ok(id) = rest.trim().parse::<i32>() {
            let mut map = SELECTED_ITEM_GROUP.lock().unwrap();
            if id >= 0 {
                map.insert(sender, id as u32);
            } else {
                map.remove(&sender);
            }
        }
    }
}

pub fn process_set_buy_click(
    game_server: &GameServer,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let Some(group_guid) = SELECTED_ITEM_GROUP.lock().unwrap().get(&sender).copied() else {
        debug!(
            "[STORE/BUY]  set Buy-Now click from {} but no item group is selected - ignoring",
            sender
        );
        return Ok(Vec::new());
    };

    {
        let mut last = LAST_SET_BUY.lock().unwrap();
        if let Some((g, when)) = last.get(&sender) {
            if *g == group_guid && when.elapsed() < Duration::from_secs(3) {
                debug!(
                    "[STORE/BUY]  duplicate set Buy-Now for group {} from {} within debounce - ignoring",
                    group_guid, sender
                );
                return Ok(Vec::new());
            }
        }
        last.insert(sender, (group_guid, Instant::now()));
    }

    let Some(group) = game_server.item_group_row_by_guid(group_guid) else {
        debug!(
            "[STORE/BUY]  set Buy-Now for group {} from {} - no matching item group definition, ignoring",
            group_guid, sender
        );
        return Ok(Vec::new());
    };

    debug!(
        "[STORE/BUY]  set Buy-Now: player {} buying item group {} ({} members)",
        sender,
        group_guid,
        group.members.len()
    );
    process_buy_item_group(game_server, &group, sender)
}

pub(crate) fn process_buy_item_group(
    game_server: &GameServer,
    group: &MarketplaceItemGroupRow,
    sender: u32,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    let group_guid = group.group_guid as u32;

    let owned: std::collections::HashSet<u32> = game_server
        .player_repositories()
        .and_then(|repos| {
            Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
                .ok()
                .map(|rt| {
                    rt.block_on(repos.inventory.get_owned_item_ids(player_guid(sender)))
                        .unwrap_or_default()
                })
        })
        .unwrap_or_default()
        .into_iter()
        .collect();

    struct Grant {
        item_id: u32,
        quantity: u32,
        definition: ItemDefinition,
    }
    let mut grants: Vec<Grant> = Vec::new();
    let mut total_cost: u32 = 0;
    for member in &group.members {
        if owned.contains(&member.item_guid) {
            continue;
        }
        let Some(definition) = game_server.items().get(&member.item_guid).cloned() else {
            debug!(
                "[STORE/BUY]  Item Set {} member {} has no ItemDefinition - skipping",
                group_guid, member.item_guid
            );
            continue;
        };
        let qty = member.quantity.max(1);
        let unit_price = game_server
            .marketplace_listings()
            .iter()
            .find(|l| {
                l.is_visible
                    && matches!(l.target, MarketplaceTarget::Item(g) if g == member.item_guid)
            })
            .map(|l| l.effective_price())
            .unwrap_or(0);
        total_cost = total_cost.saturating_add(unit_price.saturating_mul(qty));
        grants.push(Grant {
            item_id: member.item_guid,
            quantity: qty,
            definition,
        });
    }

    if grants.is_empty() {
        return Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            format!(
                "Player {} tried to buy Item Set {} but already owns every member (or none resolvable)",
                sender, group_guid
            ),
        ));
    }

    debug!(
        "[STORE/BUY]  Item Set {} buy for sender {}: granting {} new piece(s) for {} credits",
        group_guid,
        sender,
        grants.len(),
        total_cost
    );

    let result = game_server
        .lock_enforcer()
        .read_characters(|_| CharacterLockRequest {
            read_guids: vec![],
            write_guids: vec![player_guid(sender)],
            character_consumer: |_, _, mut characters_write, _| {
                let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender))
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Unknown player {} tried to buy an Item Set", sender),
                    ));
                };

                let CharacterType::Player(player) = &mut character_write_handle.stats.character_type
                else {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!("Non-player character {} tried to buy an Item Set", sender),
                    ));
                };

                if total_cost > player.credits {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::ConstraintViolated,
                        format!(
                            "Player {} tried to buy Item Set {} for {} credits but only has {}",
                            sender, group_guid, total_cost, player.credits
                        ),
                    ));
                }

                player.credits -= total_cost;
                let new_credits = player.credits;
                debug!(
                    "[STORE/BUY]  Charged {} credits for Item Set {} ({} pieces) - new balance {}",
                    total_cost,
                    group_guid,
                    grants.len(),
                    new_credits
                );

                let rt = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME).ok();
                let player_repos = game_server.player_repositories();

                let mut packets: Vec<Vec<u8>> = Vec::new();
                for grant in &grants {

                    player.inventory.insert(grant.item_id);

                    if let (Some(repos), Some(rt)) = (player_repos, rt.as_ref()) {
                        rt.block_on(async {
                            if let Err(e) = repos
                                .inventory
                                .add_item(
                                    player_guid(sender),
                                    grant.item_id as i32,
                                    grant.quantity as i32,
                                    grant.item_id as u64,
                                )
                                .await
                            {
                                debug!(
                                    "[STORE/BUY] Inventory update for set member {} failed for player {}: {}",
                                    grant.item_id, sender, e
                                );
                            } else {
                                debug!(
                                    "[STORE/BUY] Added set member {} x {} to inventory for player {}",
                                    grant.item_id, grant.quantity, sender
                                );
                            }
                        });
                    }

                    packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: AddItems {
                            data: AddItemsData {
                                item: Item {
                                    definition_id: grant.item_id,
                                    tint: 0,
                                    guid: grant.item_id,
                                    quantity: grant.quantity,
                                    num_consumed: 0,
                                    last_use_time: 0,
                                    market_data: MarketData::None,
                                    unknown2: false,
                                },
                                definition: grant.definition.clone(),
                            },
                        },
                    }));
                }

                packets.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: UpdateCredits { new_credits },
                }));

                packets.push(build_coin_store_dismiss(group_guid, 1, group_guid));

                packets.push(GamePacket::serialize(&TunneledPacket {
                    unknown1: true,
                    inner: ExecuteScriptWithStringParams {
                        script_name: "MerchantPurchasedOne".to_string(),
                        params: vec![group_guid.to_string()],
                    },
                }));

                Ok(vec![Broadcast::Single(sender, packets)])
            },
        });

    crate::game_server::handlers::minigame::persist_player_credits(sender, game_server);

    result
}

pub const LOT_ITEM_MUSTAFAR: u32 = 800001;

pub const LOT_ITEM_RYLOTH: u32 = 800002;

pub fn lot_template_for_item(item_id: u32) -> Option<i32> {
    match item_id {
        LOT_ITEM_MUSTAFAR => Some(100),
        LOT_ITEM_RYLOTH => Some(112),
        _ => None,
    }
}

fn build_coin_store_dismiss(transaction_id: u32, quantity: u32, item_id: u32) -> Vec<u8> {
    let inner_struct = CoinStoreTransactionComplete {
        dispatcher_unknown: 0,
        result: 1,
        transaction_id,
        item_record: CoinStoreItemRecord {
            transaction_type: 1,
            field_u64_a_lo: 0,
            field_u64_a_hi: 0,
            field_u32_b: 0,
            field_u64_c_lo: 0,
            field_u64_c_hi: 0,
            string_field_a: 0,
            string_field_b: 0,
            quantity,
            item_id,
            trailing_flag: 0,
        },
    };
    let mut full_inner: Vec<u8> = GamePacket::serialize(&inner_struct);

    full_inner.truncate(53);
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: full_inner,
    })
}
