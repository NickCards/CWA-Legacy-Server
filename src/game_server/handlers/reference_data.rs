use std::{fs::File, path::Path};

use crate::{
    game_server::{
        packets::{
            client_update::{ProfileStatusEntry, ProfilesStatus},
            reference_data::{
                CategoryDefinitions, ClientProfileDataDefinition, ClientProfileDataDefinitions,
                ItemClassDefinition, ItemClassDefinitions,
            },
            tunnel::TunneledPacket,
            GamePacket,
        },
        GameServer,
    },
    ConfigError,
};

pub const BATTLE_CLASS_CATALOG: &[(u32, u32, u32)] = &[
    (1, 52577, 6442),
    (1001, 52575, 6439),
    (1002, 52576, 6438),
    (1003, 52578, 6440),
];

pub const UNLOCK_SKU_TO_PROFILE: &[(u32, u32)] = &[(900002, 1002), (900003, 1003)];

pub fn profile_for_unlock_sku(item_definition_id: u32) -> Option<u32> {
    UNLOCK_SKU_TO_PROFILE
        .iter()
        .find(|(sku, _)| *sku == item_definition_id)
        .map(|(_, profile)| *profile)
}

pub fn grant_battle_class(player_guid: u64, profile_id: u32, game_server: &GameServer) -> bool {
    let (name_id, icon_id) = match profile_id {
        1 => (52577, 6442),
        1001 => (52575, 6439),
        1002 => (52576, 6438),
        1003 => (52578, 6440),
        _ => return false,
    };
    if let Some(repos) = game_server.player_repositories() {
        let rt = &*crate::DB_RUNTIME;
        if let Err(e) = rt.block_on(repos.battle_classes.grant_class(
            player_guid,
            profile_id as i32,
            name_id,
            0,
            icon_id,
        )) {
            crate::debug!(
                "[BATTLE-CLASS] grant_class failed for {} class {}: {}",
                player_guid,
                profile_id,
                e
            );
            return false;
        }
        true
    } else {
        false
    }
}

pub fn build_owned_profiles_status_packet(player_guid: u64, game_server: &GameServer) -> Vec<u8> {
    let mut owned: Vec<i32> = Vec::new();
    if let Some(repos) = game_server.player_repositories() {
        let rt = &*crate::DB_RUNTIME;
        if let Ok(ids) = rt.block_on(repos.battle_classes.get_owned_class_ids(player_guid)) {
            owned = ids;
        }
    }

    for default_owned in [1, 1001] {
        if !owned.contains(&default_owned) {
            owned.push(default_owned);
        }
    }
    let profiles_status = ProfilesStatus {
        entries: owned
            .iter()
            .map(|&id| ProfileStatusEntry {
                profile_id: id as u32,
                status: true,
            })
            .collect(),
    };
    GamePacket::serialize(&TunneledPacket {
        unknown1: true,
        inner: GamePacket::serialize(&profiles_status),
    })
}

pub fn build_client_profile_data() -> ClientProfileDataDefinitions {
    let definitions = BATTLE_CLASS_CATALOG
        .iter()
        .map(
            |&(guid, name_id, icon_set_id)| ClientProfileDataDefinition {
                profile_id: guid,
                id: guid,
                name_id,
                description_id: 0,

                profile_type: 2,
                icon_set_id,
                badge_image_set: 0,
                button_image_set: 0,
                ability_bg_image_set: 0,
                hint_id: 0,
                members_only: false,
                trial: false,
                unknown: 0,
                classes: Vec::new(),
            },
        )
        .collect();
    ClientProfileDataDefinitions { definitions }
}

pub fn load_item_classes(config_dir: &Path) -> Result<ItemClassDefinitions, ConfigError> {
    let mut file = File::open(config_dir.join("item_classes.yaml"))?;
    let definitions: Vec<ItemClassDefinition> = serde_yaml::from_reader(&mut file)?;
    Ok(ItemClassDefinitions {
        definitions: definitions
            .into_iter()
            .map(|definition| (definition.guid, definition))
            .collect(),
    })
}

pub fn load_categories(config_dir: &Path) -> Result<CategoryDefinitions, ConfigError> {
    let mut file = File::open(config_dir.join("item_categories.yaml"))?;
    Ok(serde_yaml::from_reader(&mut file)?)
}
