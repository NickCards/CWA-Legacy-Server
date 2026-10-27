use packet_serialize::{NullTerminatedString, SerializePacket};
use std::collections::BTreeMap;
use std::time::Instant;

use crate::{
    debug,
    game_server::{
        handlers::{
            authentication::ClientInfo,
            minigame::{leave_active_minigame_if_any, LeaveMinigameTarget},
        },
        packets::{
            login::{DefinePointsOfInterest, DeploymentEnv, GameSettings, LoginReply},
            player_data::InventoryItem,
            player_update::{CustomizationSlot, ItemDefinitionsReply},
            profile::{
                DataSourcePacket, MySocialProfileSchemaPacket, PlayerInfoDataSourcePacket,
                PlayerInfoSchemaPacket, SelectedSocialProfileDataSourcePacket,
                SelectedSocialProfileSchemaPacket, SocialProfileAchievement, SocialProfileInfo,
                SocialProfileMinigameScore,
            },
            tunnel::TunneledPacket,
            GamePacket, Name, Pos,
        },
        wrap_in_tunneled_client, Broadcast, GameServer, ProcessPacketError,
    },
    info,
};

use super::{
    character::{BattleClass, Character, Player, PreviousLocation, RemovalMode},
    guid::IndexedGuid,
    lock_enforcer::ZoneLockEnforcer,
    minigame::PlayerMinigameStats,
    unique_guid::player_guid,
    zone::{clean_up_zone_if_no_players, ZoneInstance},
};

async fn create_player_data(
    sender: u32,
    game_server: &GameServer,
) -> Result<
    crate::game_server::packets::player_data::Player,
    Box<dyn std::error::Error + Send + Sync>,
> {
    let guid = player_guid(sender);

    if let Some(player_repos) = game_server.player_repositories() {
        debug!("Loading player data from database for sender: {}", sender);
        debug!(
            "Searching for player with GUID: {} (converted from sender: {})",
            guid, sender
        );

        if let Some(complete_player_data) = player_repos.load_complete_player_data(guid).await? {
            debug!(
                "Found existing player in database: {} {}",
                complete_player_data.player.first_name, complete_player_data.player.last_name
            );

            let (inventory, owned_item_ids) = load_player_inventory(guid, game_server).await?;
            return Ok(convert_db_player_to_packet(
                complete_player_data,
                game_server,
                inventory,
                owned_item_ids,
            )
            .await?);
        } else {
            debug!("No existing player found in database for GUID: {}", guid);
        }
    } else {
        return Err("No player database available - database connection required".into());
    }

    Err(format!("Player with GUID {} not found in database", guid).into())
}

pub(crate) fn build_battle_class_for_switch(
    profile_id: u32,
    player_guid: u64,
    game_server: &GameServer,
) -> Option<crate::game_server::packets::player_data::BattleClass> {
    let (name_id, icon_id) = match profile_id {
        1 => (52577, 6442),
        1001 => (52575, 6439),
        1002 => (52576, 6438),
        1003 => (52578, 6440),
        _ => return None,
    };
    let rt = &*crate::DB_RUNTIME;
    rt.block_on(build_battle_class(
        profile_id,
        name_id,
        icon_id,
        profile_id as i32,
        player_guid,
        game_server,
    ))
    .ok()
}

pub(crate) const BATTLE_CLASS_RANK_THRESHOLDS: [u32; 16] = [
    0, 800, 2238, 3964, 6104, 9375, 12240, 16588, 22327, 29673, 39369, 52557, 69964, 93382, 126782,
    173183,
];

pub(crate) fn level_and_progress_for_total_xp(total_xp: u32) -> (u32, u32) {
    let mut tier = 0usize;
    for (i, &threshold) in BATTLE_CLASS_RANK_THRESHOLDS.iter().enumerate() {
        if total_xp >= threshold {
            tier = i;
        } else {
            break;
        }
    }
    let level = (tier + 1) as u32;
    let xp_in_level = total_xp - BATTLE_CLASS_RANK_THRESHOLDS[tier];
    (level, xp_in_level)
}

pub(crate) fn profile_ranks_for_class(
    guid: u32,
) -> Vec<crate::game_server::packets::player_data::ProfileRank> {
    use crate::game_server::packets::player_data::ProfileRank;

    let tier_names: &[u32] = match guid {

        1 => &[
            52717, 52718, 52719,
            52720, 52721, 52722,
            52723, 52724, 52725,
            52726, 52727, 52728,
            52729, 52730, 52731,
            52602,
        ],

        1001 => &[
            52702, 52703, 52704,
            52705, 52706, 52707,
            52708, 52709, 52710,
            52711, 52712, 52713,
            52714, 52715, 52716,
            52596,
        ],

        1002 => &[
            52732, 52733, 52734,
            52735, 52736, 52737,
            52738, 52739, 52740,
            52741, 52742, 52743,
            52744, 52745, 52746,
            52608,
        ],

        1003 => &[
            52747, 52748, 52749,
            52750, 52751, 52752,
            52753, 52754, 52755,
            52756, 52757, 52758,
            52759, 52760, 52761,
            52614,
        ],
        _ => &[],
    };

    if tier_names.is_empty() {
        return Vec::new();
    }

    let rewards = class_reward_items(guid);

    (0..BATTLE_CLASS_RANK_THRESHOLDS.len())
        .map(|i| {
            let reward_display_item_id = if i % 3 == 2 && (i / 3) < rewards.len() {
                rewards[i / 3]
            } else {
                0
            };
            let tier_span = if i == 0 {
                0
            } else {
                BATTLE_CLASS_RANK_THRESHOLDS[i] - BATTLE_CLASS_RANK_THRESHOLDS[i - 1]
            };
            ProfileRank {
                rank: (i + 1) as u32,
                required_experience: tier_span,
                reward_set_id: 0,
                name_id: tier_names[i],
                reward_display_item_id,
            }
        })
        .collect()
}

pub(crate) fn battle_class_start_script(class_guid: u32) -> Option<&'static str> {
    match class_guid {
        1 => Some("UIGlobal.showBattleClassStartTrooper"),
        1001 => Some("UIGlobal.showBattleClassStartLightSide"),
        1002 => Some("UIGlobal.showBattleClassStartDarkSide"),
        1003 => Some("UIGlobal.showBattleClassStartMercenary"),
        _ => None,
    }
}

pub(crate) fn class_reward_items(guid: u32) -> &'static [u32] {
    match guid {

        1 => &[40095, 30086, 20054, 110033, 10080],

        1001 => &[40188, 30162, 20152, 70008, 10189],

        1002 => &[40131, 30124, 20205, 70004, 10264],

        1003 => &[40207, 30172, 20164, 110062, 10203],
        _ => &[],
    }
}

pub(crate) fn rank_rewards_crossed(
    class_guid: u32,
    old_total_xp: u32,
    new_total_xp: u32,
) -> Vec<u32> {
    let rewards = class_reward_items(class_guid);
    if rewards.is_empty() || new_total_xp <= old_total_xp {
        return Vec::new();
    }

    let mut granted = Vec::new();

    for (reward_idx, &tier_index) in [3usize, 6, 9, 12, 15].iter().enumerate() {
        let threshold = BATTLE_CLASS_RANK_THRESHOLDS[tier_index];
        if old_total_xp < threshold && new_total_xp >= threshold {
            if let Some(&item) = rewards.get(reward_idx) {
                granted.push(item);
            }
        }
    }

    if granted.contains(&110062) {
        granted.push(110063);
    }

    granted
}

pub(crate) fn attachments_for_battle_class(
    battle_class: &crate::game_server::packets::player_data::BattleClass,
    game_server: &GameServer,
) -> Vec<crate::game_server::packets::item::Attachment> {
    use crate::game_server::packets::item::{Attachment, EquipmentSlot};
    let item_definitions = game_server.items();
    battle_class
        .items
        .iter()
        .filter_map(|(slot, item)| {
            let tint_override = match slot {
                EquipmentSlot::PrimarySaberShape => battle_class
                    .items
                    .get(&EquipmentSlot::PrimarySaberColor)
                    .and_then(|i| item_definitions.get(&i.guid))
                    .map(|d| d.tint),
                EquipmentSlot::SecondarySaberShape => battle_class
                    .items
                    .get(&EquipmentSlot::SecondarySaberColor)
                    .and_then(|i| item_definitions.get(&i.guid))
                    .map(|d| d.tint),
                _ => None,
            };
            item_definitions.get(&item.guid).map(|d| Attachment {
                model_name: d.model_name.clone(),
                texture_alias: d.texture_alias.clone(),
                tint_alias: d.tint_alias.clone(),
                tint: tint_override.unwrap_or(d.tint),
                composite_effect: d.composite_effect,
                slot: *slot,
            })
        })
        .collect()
}

pub(crate) fn weapon_action_bar_slot(
    def: &crate::game_server::packets::item::ItemDefinition,
) -> crate::game_server::packets::player_data::Slot {
    crate::game_server::packets::player_data::Slot {
        is_empty: false,
        icon_id: def.icon_set_id,
        icon_tint_id: 0,
        name_id: def.name_id,
        ability_type: 0,
        ability_sub_type: 5,
        area_of_effect_radius: 0.0,
        max_distance_from_player: 0.0,
        required_force_points: 0,
        is_enabled: true,
        use_cooldown_millis: 0,
        init_cooldown_millis: 0,
        unknown13: 0,
        quantity: 0,
        is_consumable: false,
        millis_since_last_use: 0,
    }
}

pub(crate) async fn build_action_bars(
    active_class_id: u32,
    player_guid: u64,
    game_server: &GameServer,
) -> Vec<crate::game_server::packets::player_data::ActionBar> {
    use crate::game_server::packets::item::EquipmentSlot;
    use crate::game_server::packets::player_data::{ActionBar, Slot};

    const INSTANT_SINGLE_TARGET: u32 = 5;
    const CASTABLE_SINGLE_TARGET: u32 = 2;

    let empty_slot = |sub_type: u32, enabled: bool, consumable: bool| Slot {
        is_empty: true,
        icon_id: 0,
        icon_tint_id: 0,
        name_id: 0,
        ability_type: 0,
        ability_sub_type: sub_type,
        area_of_effect_radius: 0.0,
        max_distance_from_player: 0.0,
        required_force_points: 0,
        is_enabled: enabled,
        use_cooldown_millis: 0,
        init_cooldown_millis: 0,
        unknown13: 0,
        quantity: 0,
        is_consumable: consumable,
        millis_since_last_use: 0,
    };

    let mut weapon_slots: Vec<Slot> = (0..4)
        .map(|_| empty_slot(INSTANT_SINGLE_TARGET, false, false))
        .collect();

    match load_player_equipment(player_guid, active_class_id as i32, game_server).await {
        Ok(equipment) => match equipment.get(&EquipmentSlot::PrimaryWeapon) {
            Some(weapon) => match game_server.items().get(&weapon.guid) {
                Some(def) => {
                    weapon_slots[0] = weapon_action_bar_slot(def);
                    info!(
                        "[HOTBAR] class {} weapon item {} -> icon {} name {}",
                        active_class_id, weapon.guid, def.icon_set_id, def.name_id
                    );
                }
                None => info!(
                    "[HOTBAR] class {} primary weapon item {} has no item def",
                    active_class_id, weapon.guid
                ),
            },
            None => info!(
                "[HOTBAR] class {} has no primary weapon equipped",
                active_class_id
            ),
        },
        Err(e) => info!(
            "[HOTBAR] class {} equipment load failed: {}",
            active_class_id, e
        ),
    }

    let consumable_slots: Vec<Slot> = (0..4)
        .map(|_| empty_slot(CASTABLE_SINGLE_TARGET, true, true))
        .collect();

    vec![
        ActionBar {
            unknown1: 1,
            unknown2: 1,
            slots: weapon_slots,
        },
        ActionBar {
            unknown1: 2,
            unknown2: 2,
            slots: consumable_slots,
        },
    ]
}

pub(crate) async fn build_battle_class(
    guid: u32,
    name_id: u32,
    icon_id: u32,
    equip_class_id: i32,
    player_guid: u64,
    game_server: &GameServer,
) -> Result<
    crate::game_server::packets::player_data::BattleClass,
    Box<dyn std::error::Error + Send + Sync>,
> {
    use crate::game_server::packets::player_data::{Ability, BattleClass, BattleClassUnknown10};

    let profile_ranks = profile_ranks_for_class(guid);

    let total_xp = match game_server.player_repositories() {
        Some(repos) => repos
            .battle_classes
            .get_progress(player_guid, equip_class_id)
            .await
            .ok()
            .flatten()
            .map(|(_lvl, _xpl, txp)| txp.max(0) as u32)
            .unwrap_or(0),
        None => 0,
    };
    let (class_level, xp_in_level) = level_and_progress_for_total_xp(total_xp);

    Ok(BattleClass {
        guid,
        name_id,
        description_id: 2837,

        selected_ability: 2,
        icon_id,
        unknown1: 0,
        badge_background_id: 0,
        badge_id: 0,
        members_only: false,
        is_combat: 1,
        item_class_data: vec![],
        unknown2: false,
        unknown3: 0,
        unknown4: 1931819892,
        unknown5: false,
        unknown6: 0,
        unknown7: profile_ranks,
        level: class_level,
        xp_in_level,
        total_xp,
        unknown8: 0,
        items: load_player_equipment(player_guid, equip_class_id, game_server).await?,
        unknown9: 0,
        abilities: vec![
            Ability::Empty,
            Ability::Empty,
            Ability::Empty,
            Ability::Empty,
            Ability::Empty,
            Ability::Empty,
            Ability::Empty,
            Ability::Empty,
        ],
        unknown10: packet_serialize::LengthlessVec(vec![BattleClassUnknown10::None]),
    })
}

async fn load_player_equipment(
    player_guid: u64,
    battle_class_id: i32,
    game_server: &GameServer,
) -> Result<
    BTreeMap<
        crate::game_server::packets::item::EquipmentSlot,
        crate::game_server::packets::player_data::EquippedItem,
    >,
    Box<dyn std::error::Error + Send + Sync>,
> {
    use crate::game_server::packets::item::EquipmentSlot;
    use crate::game_server::packets::player_data::EquippedItem;
    use std::collections::BTreeMap;

    let mut equipment_map = BTreeMap::new();

    if let Some(player_repos) = game_server.player_repositories() {
        let equipment_items = player_repos
            .battle_class_items
            .get_by_player_and_class(player_guid, battle_class_id)
            .await?;

        for equipment in equipment_items {
            if let Some(slot) = EquipmentSlot::from_database_id(equipment.equipment_slot) {
                equipment_map.insert(
                    slot,
                    EquippedItem {
                        slot,
                        guid: equipment.item_guid,
                        category: equipment.category as u32,
                    },
                );
            } else {
                debug!(
                    "Skipping equipment with unknown slot ID: {}",
                    equipment.equipment_slot
                );
            }
        }
    }

    if equipment_map.is_empty() {
        debug!("No equipment found in database for player {} battle class {}, using hardcoded defaults", player_guid, battle_class_id);
        debug!("Using hardcoded equipment: Head=20172, Hands=30167, Body=10237, Feet=40065, PrimaryWeapon=110052");
        equipment_map = BTreeMap::from([
            (
                EquipmentSlot::Head,
                EquippedItem {
                    slot: EquipmentSlot::Head,
                    guid: 20172,
                    category: 0,
                },
            ),
            (
                EquipmentSlot::Hands,
                EquippedItem {
                    slot: EquipmentSlot::Hands,
                    guid: 30167,
                    category: 0,
                },
            ),
            (
                EquipmentSlot::Body,
                EquippedItem {
                    slot: EquipmentSlot::Body,
                    guid: 10237,
                    category: 0,
                },
            ),
            (
                EquipmentSlot::Feet,
                EquippedItem {
                    slot: EquipmentSlot::Feet,
                    guid: 40065,
                    category: 0,
                },
            ),
            (
                EquipmentSlot::PrimaryWeapon,
                EquippedItem {
                    slot: EquipmentSlot::PrimaryWeapon,
                    guid: 110052,
                    category: 0,
                },
            ),
        ]);
    } else {
        debug!(
            "Loaded {} equipment items from database for player {} battle class {}",
            equipment_map.len(),
            player_guid,
            battle_class_id
        );
    }

    Ok(equipment_map)
}

async fn load_player_inventory(
    player_guid: u64,
    game_server: &GameServer,
) -> Result<(BTreeMap<u32, InventoryItem>, Vec<u32>), Box<dyn std::error::Error + Send + Sync>> {
    let mut inventory = BTreeMap::new();
    let mut owned_item_ids = Vec::new();

    if let Some(player_repos) = game_server.player_repositories() {
        let player_inventory = player_repos
            .inventory
            .get_by_player_guid(player_guid)
            .await?;

        for inventory_item in player_inventory {
            owned_item_ids.push(inventory_item.item_id as u32);

            if let Some(_item_def) = game_server.items().get(&(inventory_item.item_id as u32)) {
                inventory.insert(
                    inventory_item.item_guid as u32,
                    InventoryItem {
                        definition_id: inventory_item.item_id as u32,
                        item: crate::game_server::packets::item::Item {
                            definition_id: inventory_item.item_id as u32,
                            tint: inventory_item.tint as u32,
                            guid: inventory_item.item_guid as u32,
                            quantity: inventory_item.quantity as u32,
                            num_consumed: inventory_item.num_consumed as u32,
                            last_use_time: inventory_item.last_use_time as u32,
                            market_data: crate::game_server::packets::item::MarketData::None,
                            unknown2: false,
                        },
                    },
                );
            }
        }
    }

    if std::env::var("CWA_CARD_ASSAULT_ENABLED").as_deref() == Ok("1") {
        if let Some(repos) = game_server.player_repositories() {

            match repos.card_assault.login_packs(player_guid).await {
                Ok(counts) => {
                    crate::card_assault::inventory_view::login_refreshed(player_guid);
                    for item in crate::card_assault::inventory_view::items_from_counts(counts) {
                        if game_server.items().contains_key(&item.definition_id) && !inventory.contains_key(&item.guid) {
                            owned_item_ids.push(item.definition_id);
                            inventory.insert(item.guid, InventoryItem { definition_id: item.definition_id, item });
                        }
                    }
                }
                Err(_) => {
                    info!("Card Assault starter initialization deferred for player {}; check the persistence service", player_guid);
                    crate::card_assault::inventory_view::changed(player_guid);
                }
            }
        }
    }
    Ok((inventory, owned_item_ids))
}

async fn convert_db_player_to_packet(
    db_player: crate::database::repositories::CompletePlayerData,
    game_server: &GameServer,
    inventory: BTreeMap<u32, InventoryItem>,
    _owned_item_ids: Vec<u32>,
) -> Result<
    crate::game_server::packets::player_data::Player,
    Box<dyn std::error::Error + Send + Sync>,
> {
    use crate::game_server::packets::player_data::*;
    use std::collections::BTreeMap;

    let owned_mounts = super::mount::build_owned_mounts(
        inventory.values().map(|inv| inv.item.definition_id),
        game_server.mounts(),
        db_player.player.guid,
    );

    let owned_pets = super::pet::build_owned_pets(
        inventory.values().map(|inv| inv.item.definition_id),
        game_server.pets(),
    );

    let appearance = db_player.appearance.unwrap_or_else(|| {
        crate::database::repositories::PlayerAppearanceData {
            player_guid: db_player.player.guid,
            body_model: 484,
            head_model: "Char_CloneHead.adr".to_string(),
            hair_model: "Cust_Clone_Hair_BusinessMan.adr".to_string(),
            hair_color: 11,
            eye_color: 0,
            skin_tone: "CloneTan".to_string(),
            face_paint: "SquarishTattoo".to_string(),
            facial_hair: "".to_string(),
            head_customization_id: 0,
            hair_style_customization_id: 0,
            skin_tone_customization_id: 0,
            face_design_customization_id: 0,
            model_customization_id: 0,
        }
    });

    let location =
        db_player
            .location
            .unwrap_or_else(|| crate::database::repositories::PlayerLocationData {
                player_guid: db_player.player.guid,
                pos_x: 887.3,
                pos_y: 171.93376,
                pos_z: 1546.956,
                pos_w: 1.0,
                rot_x: 1.5,
                rot_y: 0.0,
                rot_z: 0.0,
                rot_w: 0.0,
                current_zone: None,
                instance_guid: None,
            });

    Ok(Player {
        data: PlayerData {
            account_guid: db_player.player.account_guid,
            player_guid: db_player.player.guid,
            body_model: appearance.body_model as u32,
            head_model: appearance.head_model,
            hair_model: appearance.hair_model,
            hair_color: appearance.hair_color as u32,
            eye_color: appearance.eye_color as u32,
            skin_tone: appearance.skin_tone,
            face_paint: appearance.face_paint,
            facial_hair: appearance.facial_hair,
            head_customization_id: appearance.head_customization_id as u32,
            hair_style_customization_id: appearance.hair_style_customization_id as u32,
            skin_tone_customization_id: appearance.skin_tone_customization_id as u32,
            face_design_customization_id: appearance.face_design_customization_id as u32,
            model_customization_id: appearance.model_customization_id as u32,
            pos: Pos {
                x: location.pos_x,
                y: location.pos_y,
                z: location.pos_z,
                w: location.pos_w,
            },
            rot: Pos {
                x: location.rot_x,
                y: location.rot_y,
                z: location.rot_z,
                w: location.rot_w,
            },
            name: Name {
                first_name_id: 0,
                middle_name_id: 0,
                last_name_id: 0,
                first_name: db_player.player.first_name,
                last_name: db_player.player.last_name,
            },
            credits: db_player.player.credits as u32,
            account_creation_date: db_player.player.account_creation_date,
            account_age: db_player.player.account_age as u32,
            account_play_time: db_player.player.account_play_time as u32,
            membership_unknown1: db_player.player.membership_status1,
            membership_unknown2: db_player.player.membership_status2,
            membership_unknown3: db_player.player.membership_status3,
            membership_unknown4: db_player.player.membership_status4,
            unknown9: db_player.player.unknown9 as u32,
            unknown10: db_player.player.unknown10 as u32,
            unknown11: db_player.player.unknown11 as u32,
            unknown12: db_player.player.unknown12 as u32,
            unknown13: db_player.player.unknown13 as u32,
            unknown14: db_player.player.unknown14,
            unknown15: db_player.player.unknown15 as u32,
            unknown16: db_player.player.unknown16 as u32,
            equipped_vehicles: vec![],

            battle_classes: BTreeMap::from([
                (
                    1,
                    build_battle_class(1, 52577, 6442, 1, db_player.player.guid, game_server)
                        .await?,
                ),
                (
                    1001,
                    build_battle_class(1001, 52575, 6439, 1001, db_player.player.guid, game_server)
                        .await?,
                ),
                (
                    1002,
                    build_battle_class(1002, 52576, 6438, 1002, db_player.player.guid, game_server)
                        .await?,
                ),
                (
                    1003,
                    build_battle_class(1003, 52578, 6440, 1003, db_player.player.guid, game_server)
                        .await?,
                ),
            ]),

            active_battle_class: match db_player.player.active_battle_class as u32 {
                0 => 1,
                other => other,
            },
            unknown: vec![],
            social: vec![],
            inventory,
            gender: db_player.player.gender as u32,
            quests: vec![],
            quests_unknown1: 241,
            quests_unknown2: 2513,
            quests_unknown3: true,
            quests_unknown4: 10,
            quests_unknown5: 30,
            achievements: vec![],
            acquaintances: vec![],
            recipes: vec![],
            pets: owned_pets,
            pet_unknown1: db_player.player.pet_unknown1,
            pet_unknown2: db_player.player.pet_unknown2,
            mounts: owned_mounts,

            action_bars: build_action_bars(
                match db_player.player.active_battle_class as u32 {
                    0 => 1,
                    other => other,
                },
                db_player.player.guid,
                game_server,
            )
            .await,
            unknown17: db_player.player.unknown17,
            matchmaking_queues: vec![],
            minigame_tutorials: vec![],
            power_hours: vec![],
            stats: vec![],
            vehicle_unknown1: db_player.player.vehicle_unknown1 as u32,
            vehicles: vec![],
            titles: vec![],
            equipped_title: db_player.player.equipped_title as u32,
            unknown18: vec![],
            effects: vec![],
        },
    })
}

pub fn log_in(
    sender: u32,
    game_server: &GameServer,
    client_ticket: Option<String>,
) -> Result<Vec<Broadcast>, ProcessPacketError> {
    game_server.lock_enforcer().write_characters(
        |characters_table_write_handle, minigame_data_lock_enforcer| {
            let zones_lock_enforcer: ZoneLockEnforcer<'_> = minigame_data_lock_enforcer.into();

            let mut complete_player_data = if let Some(player_repos) = game_server.player_repositories() {
                match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                    Ok(rt) => {
                        match rt.block_on(player_repos.load_complete_player_data(player_guid(sender))) {
                            Ok(Some(data)) => {
                                debug!("Successfully loaded complete player data from database");
                                Some(data)
                            },
                            Ok(None) => {
                                debug!("No player found in database");
                                None
                            },
                            Err(e) => {
                                debug!("Error loading player data: {}", e);
                                None
                            }
                        }
                    }
                    Err(e) => {
                        debug!("Failed to create Tokio runtime: {}", e);
                        None
                    }
                }
            } else {
                debug!("No player database available");
                None
            };

            if let Some(ref mut data) = complete_player_data {
                if let Some(ref mut location) = data.location {
                    if let Some(zone) = location.current_zone {
                        let is_arena = game_server
                            .minigames()
                            .stage_configs()
                            .any(|stage| stage.stage_config.zone_template_guid() as i32 == zone);
                        let is_housing_lot = matches!(zone, 100 | 112);
                        if is_arena || is_housing_lot {
                            info!(
                                "Player {} was saved inside {} zone {} - redirecting to safe hub on login",
                                sender,
                                if is_arena { "minigame arena" } else { "housing lot" },
                                zone
                            );
                            location.pos_x = 96.35614;
                            location.pos_y = 10.14622;
                            location.pos_z = -181.2616;
                            location.pos_w = 1.0;
                            location.rot_x = 0.9963789;
                            location.rot_y = 0.0;
                            location.rot_z = -0.08502455;
                            location.rot_w = 1.0;
                            location.current_zone = Some(24);
                            location.instance_guid = None;
                        }
                    }
                }
            }

            let complete_player_data_for_profile = complete_player_data.clone();

            let player_zone_template = if let Some(ref data) = complete_player_data {
                if let Some(ref location) = data.location {
                    let zone = location.current_zone.unwrap_or(24);
                    debug!("Loading player {} into saved zone {} (instance: {:?}) at position ({:.1}, {:.1}, {:.1})",
                          sender, zone, location.instance_guid,
                          location.pos_x, location.pos_y, location.pos_z);
                    zone as u8
                } else {
                    debug!("No location data found for player {}, using default zone 24", sender);
                    24
                }
            } else {
                debug!("No player data found for player {}, using default zone 24", sender);
                24
            };

            let mut packets = Vec::new();

            let deployment_env = TunneledPacket {
                unknown1: true,
                inner: DeploymentEnv {
                    environment: NullTerminatedString("prod".to_string()),
                },
            };
            packets.push(GamePacket::serialize(&deployment_env));

            let (instance_guid, mut zone_packets) =
                zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                    let instance_guid = game_server.get_or_create_instance(
                        characters_table_write_handle,
                        zones_table_write_handle,
                        player_zone_template,
                        1,
                    )?;
                    let zone_read_handle =
                        zones_table_write_handle.get(instance_guid).unwrap().read();
                    Ok::<(u64, Vec<Vec<u8>>), ProcessPacketError>((
                        zone_read_handle.guid(),
                        zone_read_handle.send_self(sender)?,
                    ))
                })?;
            packets.append(&mut zone_packets);

            let settings = TunneledPacket {
                unknown1: true,
                inner: GameSettings {
                    unknown1: 4,
                    unknown2: 7,
                    unknown3: 268,
                    unknown4: true,
                    time_scale: 1.0,
                },
            };
            packets.push(GamePacket::serialize(&settings));

            let item_defs = TunneledPacket {
                unknown1: true,
                inner: ItemDefinitionsReply {
                    definitions: game_server.items(),
                },
            };
            packets.push(GamePacket::serialize(&item_defs));

            let player_data = if let Some(data) = complete_player_data {
                let player_guid = player_guid(sender);
                debug!(" Login Debug: sender={}, player_guid={}", sender, player_guid);

                match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                    Ok(rt) => {
                        match rt.block_on(async {
                            let (inventory, owned_item_ids) = load_player_inventory(player_guid, game_server).await?;
                            convert_db_player_to_packet(data.clone(), game_server, inventory, owned_item_ids).await
                        }) {
                            Ok(player_data) => player_data,
                            Err(e) => {
                                debug!("Failed to load player data: {}, falling back to empty inventory", e);
                                match rt.block_on(convert_db_player_to_packet(data, game_server, BTreeMap::new(), Vec::new())) {
                                    Ok(player_data) => player_data,
                                    Err(e2) => {
                                        return Err(ProcessPacketError::new(
                                            crate::game_server::ProcessPacketErrorType::DatabaseError,
                                            format!("Failed to convert player data: {}", e2)
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        debug!("Failed to create Tokio runtime: {}", e);
                        return Err(ProcessPacketError::new(
                            crate::game_server::ProcessPacketErrorType::DatabaseError,
                            format!("Failed to create async runtime: {}", e)
                        ));
                    }
                }
            } else {
                return Err(ProcessPacketError::new(
                    crate::game_server::ProcessPacketErrorType::DatabaseError,
                    format!("Player with GUID {} not found in database", player_guid(sender))
                ));
            };

            info!(
                "[BATTLE-CLASS]  Player packet for guid {} carries {} battle class(es) (active={}): {:?}",
                player_data.data.player_guid,
                player_data.data.battle_classes.len(),
                player_data.data.active_battle_class,
                player_data.data.battle_classes.keys().collect::<Vec<_>>()
            );

            let player = TunneledPacket {
                unknown1: true,
                inner: player_data.clone(),
            };
            packets.push(GamePacket::serialize(&player));

            debug!(" PHASE 3: Initializing social system for player {}", player_data.data.player_guid);
            let player_full_name = format!("{} {}", player_data.data.name.first_name, player_data.data.name.last_name);
            let social_packets = crate::game_server::packets::social_system::initialize_social_system(
                player_data.data.player_guid as u32,
                player_full_name
            );

            packets.extend(social_packets);
            debug!(" Social system initialized - sent {} separate packets", packets.len());

            let profile_config = game_server.profile_config();

            let client_cas_session_id = format!("session_player_{}", player_data.data.player_guid);
            debug!("Created session identifier for player GUID {}", player_data.data.player_guid);
            let client_info = if let Some(real_ticket) = &client_ticket {
                ClientInfo {
                    cas_session_id: client_cas_session_id.clone(),
                    ticket: real_ticket.clone(),
                    encryption_key: "dev_key".to_string(),
                    live_gamer: false,
                    country: "US".to_string(),
                    locale: 8,
                    loading_screen_id: -1,
                }
            } else {

                ClientInfo {
                    cas_session_id: client_cas_session_id.clone(),
                    ticket: "dev_token".to_string(),
                    encryption_key: "dev_key".to_string(),
                    live_gamer: false,
                    country: "US".to_string(),
                    locale: 8,
                    loading_screen_id: -1,
                }
            };

            let login_reply = TunneledPacket {
                unknown1: true,
                inner: LoginReply {
                    logged_in: true,
                    cas_session_id: client_cas_session_id.clone(),
                    player_guid: player_data.data.player_guid,
                    player_name: player_data.data.name.to_string(),
                },
            };
            packets.push(GamePacket::serialize(&login_reply));
            info!("Sending LoginReply for player GUID {}", player_data.data.player_guid);

            let player_guid = player_data.data.player_guid;
            match game_server.session_validator().register_client(sender, client_info, player_guid) {
                Ok(validated_session) => {
                    debug!(" Successfully registered authentication session for sender {} (player GUID {})",
                          sender, player_guid);
                    debug!("   - Session valid: {}", validated_session.session_data.is_valid);
                    debug!("   - Can edit profile: {}", validated_session.can_edit_profile(player_guid));
                },
                Err(auth_error) => {
                    info!(" Failed to register authentication session: {}", auth_error);
                }
            }

            debug!(" CRITICAL DEBUG:");
            debug!("   - Client sender ID: {}", sender);
            debug!("   - Player GUID in data: {}", player_data.data.player_guid);
            debug!("   - Player name: {}", player_data.data.name);
            debug!("   - Sending MySocialProfile for GUID: {}", player_data.data.player_guid);
            debug!(" Profile content from config:");
            debug!("   - Selected Hero ID: {}", profile_config.default_social_profile.selected_hero_id);
            debug!("   - Selected Quote ID: {}", profile_config.default_social_profile.selected_quote_id);
            debug!("   - Selected Hobby ID: {}", profile_config.default_social_profile.selected_hobby_id);

            let hero_name = profile_config.get_hero_name(profile_config.default_social_profile.selected_hero_id);
            let quote_text = profile_config.get_quote_text(profile_config.default_social_profile.selected_quote_id);
            let hobby_name = profile_config.get_hobby_name(profile_config.default_social_profile.selected_hobby_id);

            debug!(" Resolved profile content:");
            debug!("   - Hero Name: {}", hero_name);
            debug!("   - Quote Text: {}", quote_text);
            debug!("   - Hobby Name: {}", hobby_name);
            let mut social_profile_packet = MySocialProfileSchemaPacket {
                player_guid: player_data.data.player_guid as u32,
                player_name: format!("{} {}", player_data.data.name.first_name, player_data.data.name.last_name),
                creation_date: "2024-01-01".to_string(),
                is_friend: false,
                is_ignored: false,
                is_editable: false,

                selected_hero_id: profile_config.default_social_profile.selected_hero_id,
                selected_hero_name: hero_name.clone(),
                selected_quote_id: profile_config.default_social_profile.selected_quote_id,
                selected_quote_text: quote_text.clone(),
                selected_hobby_id: profile_config.default_social_profile.selected_hobby_id,
                selected_hobby_name: hobby_name.clone(),
                minigame_scores: profile_config
                    .sample_minigame_scores
                    .iter()
                    .map(|score| SocialProfileMinigameScore {
                        game_name: format!("Stage {}", score.stage_guid),
                        game_score: score.high_score,
                        rank: score.rank_position,
                        play_time: score.total_play_time,
                        times_played: score.times_played,
                        game_icon: format!("icon_{}.dds", score.stage_guid),
                    })
                    .collect(),
                achievements: profile_config
                    .sample_achievements
                    .iter()
                    .map(|ach| SocialProfileAchievement {
                        trophy_progress: ach.progress_current,
                        is_complete: ach.is_completed,
                        progress: ach.progress_current,
                        progress_text: format!("{}/{}", ach.progress_current, ach.progress_total),
                        points: ach.point_value,
                        trophy_icon: format!("icon_{}.dds", ach.icon_id),
                        category_name: format!("Category {}", ach.category_id),
                        stage_name: format!("Achievement {}", ach.name_id),
                    })
                    .collect(),
                social: {
                    let hero_name = profile_config.get_hero_name(profile_config.default_social_profile.selected_hero_id);
                    debug!("Profile hero name: {}", hero_name);
                    vec![
                        SocialProfileInfo {
                            profile_type: "Hero".to_string(),
                            selection: hero_name,
                            icon: format!("icon_{}.dds", profile_config.get_default_hero().map(|h| h.icon_id).unwrap_or(0)),
                        },
                    SocialProfileInfo {
                        profile_type: "Quote".to_string(),
                        selection: profile_config.get_quote_text(profile_config.default_social_profile.selected_quote_id),
                        icon: format!("icon_{}.dds", profile_config.get_default_quote().map(|q| q.icon_id).unwrap_or(0)),
                    },
                        SocialProfileInfo {
                            profile_type: "Hobby".to_string(),
                            selection: profile_config.get_hobby_name(profile_config.default_social_profile.selected_hobby_id),
                            icon: format!("icon_{}.dds", profile_config.get_default_hobby().map(|h| h.icon_id).unwrap_or(0)),
                        },
                    ]
                },
            };

            debug!(" ATTEMPTING to set profile editability:");
            debug!("   - Sender: {}", sender);
            debug!("   - Target Player GUID: {}", player_data.data.player_guid);
            debug!("   - Initial is_editable: {}", social_profile_packet.is_editable);

            if let Err(auth_error) = game_server.session_validator().set_profile_editability(
                sender,
                player_data.data.player_guid,
                &mut social_profile_packet
            ) {
                info!(" Failed to set profile editability: {}", auth_error);

                social_profile_packet.is_editable = false;
                debug!(" FORCED is_editable to FALSE due to auth error");
            } else {
                debug!(" Successfully set profile editability");
            }

            debug!(" Profile editability set: is_editable={} for sender {} viewing player {}",
                  social_profile_packet.is_editable, sender, player_data.data.player_guid);

            let is_editable = social_profile_packet.is_editable;

            if social_profile_packet.is_editable {

                let my_profile_packet = DataSourcePacket {
                    data_source_name: "BaseClient.MySocialProfile".to_string(),
                    data: social_profile_packet.clone(),
                };
                packets.push(my_profile_packet.serialize());
                debug!(" Sent BaseClient.MySocialProfile (OWN profile) for player {}", player_data.data.player_guid);
            } else {

                let selected_profile_data = SelectedSocialProfileSchemaPacket {
                    player_name: format!("{} {}", player_data.data.name.first_name, player_data.data.name.last_name),
                    creation_date: social_profile_packet.creation_date.clone(),
                    is_friend: social_profile_packet.is_friend,
                    is_ignored: social_profile_packet.is_ignored,
                    minigame_scores: social_profile_packet.minigame_scores.clone(),
                    achievements: social_profile_packet.achievements.clone(),
                    social: social_profile_packet.social.clone(),
                    is_editable: false,
                };

                let selected_profile_packet = SelectedSocialProfileDataSourcePacket {
                    data_source_name: "BaseClient.SelectedSocialProfile".to_string(),
                    data: selected_profile_data,
                };
                packets.push(selected_profile_packet.serialize());
                debug!(" Sent BaseClient.SelectedSocialProfile (OTHER profile) for player {}", player_data.data.player_guid);
            }

            let player_info_packet = PlayerInfoSchemaPacket {
                guid: player_data.data.player_guid as u32,
                name: format!("{} {}", player_data.data.name.first_name, player_data.data.name.last_name),
                num_coins: player_data.data.credits as u32,
                wallet: player_data.data.credits as u32,
                creation_date: "2024-01-01".to_string(),
                age: 365,
                play_time: 12000,
                is_member: true,
                gender: 1,
                race: 1,
            };

            let player_info_datasource = PlayerInfoDataSourcePacket {
                data_source_name: "BaseClient.PlayerInfo".to_string(),
                data: player_info_packet,
            };
            packets.push(player_info_datasource.serialize());

            let player_full_name = format!("{} {}", player_data.data.name.first_name, player_data.data.name.last_name);
            let zone_name = game_server.read_zone_templates()
                .get(&player_zone_template)
                .map(|z| z.asset_name.clone())
                .unwrap_or_else(|| "Unknown".to_string());

            super::uchat_handler::ONLINE_PLAYERS.player_online(
                player_guid,
                player_full_name.clone(),
                zone_name.clone(),
            );
            info!(" Registered {} (GUID: {}) as ONLINE in {}", player_full_name, player_guid, zone_name);

            match super::uchat_handler::send_friend_list(player_guid, sender, game_server) {
                Ok(friend_broadcasts) => {
                    for broadcast in friend_broadcasts {
                        if let crate::game_server::Broadcast::Single(_, packet_data) = broadcast {
                            for packet in packet_data {
                                packets.push(packet);
                            }
                        }
                    }
                    debug!("  Sent friends list using UChatHandler");
                }
                Err(_) => {
                    debug!("  Failed to send friends list");
                }
            }

            if is_editable {
                debug!(" Sent MySocialProfile (OWN), Profiles, AND PlayerInfo DataSources for GUID {}", player_data.data.player_guid);

            {
                {
                        match &complete_player_data_for_profile {
                            Some(complete_data) => {

                                let player_context_packets = crate::game_server::handlers::player_context::PlayerContextHandler::send_login_player_context(
                                    &game_server,
                                    sender,
                                    &complete_data.player,
                                    &client_cas_session_id,
                                );
                                if !player_context_packets.is_empty() {
                                    packets.push(player_context_packets);
                                    debug!(" Sent player context establishment packets for GUID {}", complete_data.player.guid);
                                }

                                debug!(" STARTING Active Profile ID establishment for login");
                                let active_profile_packet = crate::game_server::packets::active_profile::ActiveProfileHandler::establish_active_profile_id(
                                    complete_data.player.guid,
                                    &client_cas_session_id,
                                );
                                let mut active_profile_buffer = Vec::new();
                                let buffer_size_before = active_profile_buffer.len();
                                active_profile_packet.serialize(&mut active_profile_buffer);
                                let buffer_size_after = active_profile_buffer.len();

                                if !active_profile_buffer.is_empty() {
                                    packets.push(active_profile_buffer.clone());
                                    debug!(" ACTIVE PROFILE PACKET SENT:");
                                    debug!("   - Profile ID: {}", crate::game_server::packets::active_profile::ActiveProfileHandler::get_profile_id_from_guid(complete_data.player.guid));
                                    debug!("   - Player GUID: {}", complete_data.player.guid);
                                    debug!("   - Buffer size: {} bytes (before: {}, after: {})", buffer_size_after - buffer_size_before, buffer_size_before, buffer_size_after);
                                    debug!("   - Total packets queued: {}", packets.len());
                                } else {
                                    debug!(" ACTIVE PROFILE PACKET FAILED: Empty buffer!");
                                }

                                debug!(" TESTING: DataSource-only approach for GUID {}", complete_data.player.guid);
                            },
                            None => debug!("No complete player data available for profile packets"),
                        }
                }
            }
            } else {
                debug!(" Sent SelectedSocialProfile (OTHER), Profiles, AND PlayerInfo DataSources for GUID {}", player_data.data.player_guid);
            }

            let minigame_score_rows = if let Some(player_repos) = game_server.player_repositories() {
                match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                    Ok(rt) => {
                        match rt.block_on(
                            player_repos
                                .minigame_scores
                                .get_player_scores(crate::game_server::handlers::unique_guid::player_guid(sender)),
                        ) {
                            Ok(rows) => {
                                debug!(
                                    "[MINIGAME-SCORE]  Loaded {} past stage scores for player_guid={} (sender={}) from DB",
                                    rows.len(),
                                    crate::game_server::handlers::unique_guid::player_guid(sender),
                                    sender
                                );
                                rows
                            }
                            Err(e) => {
                                debug!(
                                    "[MINIGAME-SCORE]  Failed to load past scores for player {}: {} - starting with empty stats",
                                    sender, e
                                );
                                Vec::new()
                            }
                        }
                    }
                    Err(e) => {
                        debug!(
                            "[MINIGAME-SCORE]  Failed to create tokio runtime for score load: {} - starting with empty stats",
                            e
                        );
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };

            let minigame_stage_rows = if let Some(player_repos) = game_server.player_repositories() {
                match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME) {
                    Ok(rt) => match rt.block_on(
                        player_repos
                            .minigame_scores
                            .get_stages_for_player(crate::game_server::handlers::unique_guid::player_guid(sender)),
                    ) {
                        Ok(rows) => {
                            debug!(
                                "[STAGE-UNLOCK]  Loaded {} PlayerMinigameStages rows for player_guid={} (sender={})",
                                rows.len(),
                                crate::game_server::handlers::unique_guid::player_guid(sender),
                                sender
                            );
                            rows
                        }
                        Err(e) => {
                            debug!(
                                "[STAGE-UNLOCK]  Failed to load stage rows for player {}: {} - every stage gated by cascade",
                                sender, e
                            );
                            Vec::new()
                        }
                    },
                    Err(e) => {
                        debug!(
                            "[STAGE-UNLOCK]  Failed to create tokio runtime for stage load: {} - cascade only",
                            e
                        );
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };

            let minigame_stats = PlayerMinigameStats::from_db_rows(
                minigame_score_rows
                    .iter()
                    .map(|r| (r.minigame_id, r.high_score)),
                minigame_stage_rows
                    .iter()
                    .map(|r| (r.stage_guid, r.is_completed, r.is_unlocked)),
            );

            if !minigame_score_rows.is_empty() {
                use crate::game_server::packets::minigame_leaderboard::{
                    GameTopScoreEntry, SocialPacketHighScoreUpdate,
                };
                let player_guid_u64 =
                    crate::game_server::handlers::unique_guid::player_guid(sender);
                let player_name = format!(
                    "{} {}",
                    player_data.data.name.first_name, player_data.data.name.last_name
                );

                let mut highscore_packets = Vec::with_capacity(minigame_score_rows.len());
                for row in &minigame_score_rows {
                    let packet = SocialPacketHighScoreUpdate {
                        entry: GameTopScoreEntry {
                            player_guid: player_guid_u64,
                            player_name: player_name.clone(),
                            stage_guid: row.minigame_id as u32,
                            score: row.high_score.max(0) as u32,
                            time: row.last_played_date.max(0) as u32,
                            times_played: row.times_played.max(0) as u32,
                            rank: row.personal_rank.max(0) as u32,
                        },
                    };
                    let raw = packet.serialize_raw();
                    let wrapped = wrap_in_tunneled_client(&raw);
                    debug!(
                        "[MINIGAME-SCORE]  Queued SocialPacketHighScoreUpdate \
                         stage_guid={} score={} times_played={} rank={} ({} raw, {} wrapped)",
                        row.minigame_id,
                        row.high_score,
                        row.times_played,
                        row.personal_rank,
                        raw.len(),
                        wrapped.len()
                    );
                    highscore_packets.push(wrapped);
                }

                crate::game_server::handlers::housing::clear_pending_highscores(sender);
                crate::game_server::handlers::housing::enqueue_highscore_packets(
                    sender,
                    highscore_packets,
                );
            }

            crate::card_assault::bridge::login(player_guid);
            characters_table_write_handle.insert(Character::from_player(
                sender,
                player_data.data.pos,
                player_data.data.rot,
                instance_guid,
                Player {
                    pending_world_reward: None,
                    pending_tcg_redemption: None,
                    first_load: true,
                    ready: false,
                    name: player_data.data.name.clone(),
                    squad_guid: None,
                    member: player_data.data.membership_unknown1,
                    credits: player_data.data.credits,
                    hp: Player::DEFAULT_MAX_HP,
                    max_hp: Player::DEFAULT_MAX_HP,
                    combat_target: None,
                    auto_attacking: false,
                    next_attack_ready: Instant::now(),
                    shot_counter: 0,
                    battle_classes: player_data
                        .data
                        .battle_classes
                        .clone()
                        .into_iter()
                        .map(|(battle_class_guid, battle_class)| {
                            (
                                battle_class_guid,
                                BattleClass {
                                    items: battle_class.items,
                                    total_xp: battle_class.total_xp,
                                },
                            )
                        })
                        .collect(),
                    active_battle_class: player_data.data.active_battle_class,
                    inventory: player_data.data.inventory.keys().cloned().collect(),
                    customizations: {

                        let mut cust_map = std::collections::BTreeMap::new();
                        if player_data.data.head_customization_id > 0 {
                            cust_map.insert(CustomizationSlot::HeadModel, player_data.data.head_customization_id);
                        }
                        if player_data.data.hair_style_customization_id > 0 {
                            cust_map.insert(CustomizationSlot::HairStyle, player_data.data.hair_style_customization_id);
                        }
                        if player_data.data.skin_tone_customization_id > 0 {
                            cust_map.insert(CustomizationSlot::SkinTone, player_data.data.skin_tone_customization_id);
                        }
                        if player_data.data.face_design_customization_id > 0 {
                            cust_map.insert(CustomizationSlot::FacePattern, player_data.data.face_design_customization_id);
                        }
                        if player_data.data.model_customization_id > 0 {
                            cust_map.insert(CustomizationSlot::BodyModel, player_data.data.model_customization_id);
                        }

                        let customizations_catalog = game_server.customizations();
                        if let Some(c) = customizations_catalog.values().find(|c| {
                            c.customization_slot == CustomizationSlot::HairColor
                                && c.customization_param2 == player_data.data.hair_color
                        }) {
                            cust_map.insert(CustomizationSlot::HairColor, c.guid);
                        }
                        if let Some(c) = customizations_catalog.values().find(|c| {
                            c.customization_slot == CustomizationSlot::EyeColor
                                && c.customization_param2 == player_data.data.eye_color
                        }) {
                            cust_map.insert(CustomizationSlot::EyeColor, c.guid);
                        }
                        if !player_data.data.facial_hair.is_empty() {
                            if let Some(c) = customizations_catalog.values().find(|c| {
                                c.customization_slot == CustomizationSlot::FacialHair
                                    && c.customization_param1 == player_data.data.facial_hair
                            }) {
                                cust_map.insert(CustomizationSlot::FacialHair, c.guid);
                            }
                        }

                        cust_map
                    },
                    minigame_stats,
                    minigame_status: None,
                    update_previous_location_on_leave: true,
                    previous_location: PreviousLocation {
                        template_guid: player_zone_template,
                        pos: player_data.data.pos,
                        rot: player_data.data.rot,
                    },
                },
                game_server,
            ));

            Ok(vec![Broadcast::Single(sender, packets)])
        },
    )
}

pub fn log_out(sender: u32, game_server: &GameServer) -> Vec<Broadcast> {
    debug!("Logging out player {}", sender);
    crate::card_assault::bridge::logout(player_guid(sender));
    super::minigame::persist_player_credits(sender, game_server);

    let player_guid_u64 = player_guid(sender);
    if let Some((player_name, _)) =
        super::uchat_handler::ONLINE_PLAYERS.player_offline(player_guid_u64)
    {
        info!(" Removed {} from online players", player_name);
    }

    game_server.lock_enforcer().write_characters(
        |characters_table_write_handle, minigame_data_lock_enforcer| {
            minigame_data_lock_enforcer.write_minigame_data(
                |minigame_data_write_handle, zones_lock_enforcer| {
                    zones_lock_enforcer.write_zones(|zones_table_write_handle| {
                        let mut broadcasts = Vec::new();

                        let leave_minigame_result = leave_active_minigame_if_any(
                            LeaveMinigameTarget::Single(sender),
                            characters_table_write_handle,
                            minigame_data_write_handle,
                            zones_table_write_handle,
                            None,
                            false,
                            game_server,
                        );
                        match leave_minigame_result {
                            Ok((mut leave_minigame_broadcasts, save_jobs)) => {
                                broadcasts.append(&mut leave_minigame_broadcasts);

                                if !save_jobs.is_empty() {
                                    info!("[MINIGAME-SCORE]  {} save jobs from logout leave path are being dropped (write-lock context); player {} was mid-SaberDuel.", save_jobs.len(), sender);
                                }
                            }
                            Err(err) => debug!("Unable to remove player {} from minigame as they were logging out: {}", sender, err),
                        }

                        let Some((character, (_, instance_guid, chunk), ..)) =
                            characters_table_write_handle.remove(player_guid(sender))
                        else {
                            return broadcasts;
                        };

                        let other_players_nearby = ZoneInstance::other_players_nearby(
                            Some(sender),
                            chunk,
                            instance_guid,
                            characters_table_write_handle,
                        );

                        let remove_packets = character
                            .read()
                            .stats
                            .remove_packets(RemovalMode::default());
                        broadcasts.push(Broadcast::Multi(other_players_nearby, remove_packets));

                        clean_up_zone_if_no_players(
                            instance_guid,
                            characters_table_write_handle,
                            zones_table_write_handle,
                        );

                        broadcasts
                    })
                },
            )
        },
    )
}

pub fn send_points_of_interest(game_server: &GameServer) -> Vec<Vec<u8>> {
    let mut points = Vec::new();
    for point_of_interest in game_server.points_of_interest().values() {
        points.push(point_of_interest.into());
    }

    vec![GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: DefinePointsOfInterest { points },
    })]
}
