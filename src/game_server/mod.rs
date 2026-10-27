use std::backtrace::Backtrace;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Display;
use std::io::{Cursor, Error};
use std::num::ParseIntError;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use std::vec;

use byteorder::{LittleEndian, ReadBytesExt};
use crossbeam_channel::Sender;
use enum_iterator::Sequence;
use packet_serialize::SerializePacket;
use parking_lot::RwLock;

use handlers::character::{
    Character, CharacterCategory, CharacterType, Chunk, MinigameMatchmakingGroup,
};
use handlers::chat::process_chat_packet;
use handlers::command::process_command;
use handlers::guid::{GuidTable, GuidTableIndexer, IndexedGuid};
use handlers::housing::{
    clear_pending_fixtures, drain_fixture_batches, enqueue_fixture_packets,
    fixture_spawn_packets_for_zone, process_housing_packet,
};
use handlers::inventory::{
    customizations_from_guids, load_customization_item_mappings, load_customizations,
    load_default_sabers, process_inventory_packet, update_saber_tints, DefaultSaber,
};
use handlers::item::load_item_definitions;
use handlers::lock_enforcer::{
    CharacterLockEnforcer, CharacterLockRequest, CharacterTableWriteHandle, LockEnforcerSource,
    ZoneLockEnforcer, ZoneLockRequest, ZoneTableWriteHandle,
};
use handlers::login::{log_in, log_out, send_points_of_interest};
use handlers::minigame::{
    create_active_minigame_if_uncreated, load_all_minigames, process_minigame_packet,
    AllMinigameConfigs,
};
use handlers::mount::{load_mounts, process_mount_packet, MountConfig};
use handlers::pet::{broadcast_pet_follow, process_pet_packet};
use handlers::update_position::UpdatePositionPacket;

use handlers::reference_data::{load_categories, load_item_classes};
use handlers::store::{build_costs_from_marketplace, load_cost_map, CostEntry};
use handlers::test_data::make_test_nameplate_image;
use handlers::tick::{
    enqueue_tickable_chunks, enqueue_tickable_minigames, tick_matchmaking_groups, tick_minigame,
    tick_single_chunk,
};
use handlers::time::make_game_time_sync;
use handlers::unique_guid::{
    player_guid, shorten_player_guid, shorten_zone_index, zone_instance_guid, zone_template_guid,
};
use handlers::zone::{
    load_zones, teleport_anywhere, teleport_within_zone, DestinationZoneInstance,
    PointOfInterestConfig, ZoneInstance, ZoneTemplate,
};
use packets::client_update::{Health, Power, PreloadCharactersDone, Stat, StatId, Stats};
use packets::item::ItemDefinition;
use packets::login::{LoginRequest, WelcomeScreen, ZoneDetailsDone};
use packets::player_update::{Customization, InitCustomizations, QueueAnimation, UpdateWieldType};
use packets::reference_data::{
    CategoryDefinitions, ItemClassDefinitions, ItemGroupDefinition, ItemGroupDefinitions,
    ItemGroupItem,
};
use packets::store::StoreItemList;
use packets::tunnel::{TunneledPacket, TunneledWorldPacket};
use packets::update_position::{PlayerJump, UpdatePlayerPlatformPosition, UpdatePlayerPosition};
use packets::zone::PointOfInterestTeleportRequest;
use packets::{GamePacket, OpCode};
use rand::Rng;

use middleware::SessionValidator;

use crate::database::repositories::PlayerRepositories;
use crate::database::repositories::{
    CustomizationsRepository, ItemCategoriesRepository, ItemClassesRepository, ItemsRepository,
    MountsRepository,
};
use crate::{debug, info, ConfigError};

use crate::database::repositories::{
    HouseFixtureRow, HouseFixturesRepository, MarketplaceBillboardRow,
    MarketplaceBillboardsRepository, MarketplaceCategoriesRepository, MarketplaceCategoryGroupRow,
    MarketplaceCategoryRow, MarketplaceItemGroupMemberRow, MarketplaceItemGroupRow,
    MarketplaceItemGroupsRepository, MarketplaceListing, MarketplaceRepository, PetConfigRow,
    PetsRepository,
};
use packet_serialize::{DeserializePacket, DeserializePacketError};

pub struct PlayerSyncManager {
    dirty_positions: Arc<RwLock<HashSet<u64>>>,

    last_sync: Arc<RwLock<Instant>>,
}

impl PlayerSyncManager {
    pub fn new() -> Self {
        Self {
            dirty_positions: Arc::new(RwLock::new(HashSet::new())),
            last_sync: Arc::new(RwLock::new(Instant::now())),
        }
    }

    pub fn mark_position_dirty(&self, player_guid: u64) {
        self.dirty_positions.write().insert(player_guid);
    }

    pub fn take_dirty_positions(&self) -> HashSet<u64> {
        std::mem::take(&mut *self.dirty_positions.write())
    }

    pub fn update_last_sync(&self) {
        *self.last_sync.write() = Instant::now();
    }

    pub fn time_since_last_sync(&self) -> std::time::Duration {
        self.last_sync.read().elapsed()
    }
}

pub mod handlers;
pub mod middleware;
pub mod packets;
pub mod profile_config;

fn verified_login_guid(
    lookup: Option<Result<Option<u64>, crate::persistence::PersistenceError>>,
) -> Result<u32, ProcessPacketError> {
    match lookup {
        Some(Ok(Some(guid))) if guid > 0 => shorten_player_guid(guid),
        Some(Ok(_)) => Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            "No active session found for login ticket".to_string(),
        )),
        _ => Err(ProcessPacketError::new(
            ProcessPacketErrorType::ConstraintViolated,
            "Session verification is unavailable".to_string(),
        )),
    }
}

#[cfg(test)]
mod session_security_tests {
    use super::verified_login_guid;

    #[test]
    fn missing_unavailable_and_invalid_sessions_never_authorize_login() {
        assert!(verified_login_guid(None).is_err());
        assert!(verified_login_guid(Some(Err(crate::persistence::PersistenceError::api("offline")))).is_err());
        assert!(verified_login_guid(Some(Ok(None))).is_err());
        assert!(verified_login_guid(Some(Ok(Some(0)))).is_err());
        assert!(verified_login_guid(Some(Ok(Some(u64::MAX)))).is_err());
    }

    #[test]
    fn only_the_server_verified_player_identity_is_returned() {
        assert_eq!(verified_login_guid(Some(Ok(Some(42)))).unwrap(), 42);
    }
}

pub fn wrap_in_tunneled_client(raw_packet: &[u8]) -> Vec<u8> {
    use packet_serialize::SerializePacket;
    let mut buffer = Vec::new();

    packets::OpCode::TunneledClient.serialize(&mut buffer);

    1u8.serialize(&mut buffer);

    (raw_packet.len() as u32).serialize(&mut buffer);

    buffer.extend_from_slice(raw_packet);

    if raw_packet.len() >= 2
        && (raw_packet[0] == 0x4a || raw_packet[0] == 0x48)
        && raw_packet[1] == 0x00
    {
        let hex_full: Vec<String> = buffer.iter().map(|b| format!("{:02x}", b)).collect();
        crate::debug!(
            "    TunneledClient wrap ({} bytes total, inner {} bytes, inner opcode 0x{:02x}): [{}]",
            buffer.len(),
            raw_packet.len(),
            raw_packet[0],
            hex_full.join(" ")
        );
    }

    buffer
}

pub fn wrap_in_tunneled_world(raw_packet: &[u8]) -> Vec<u8> {
    use packet_serialize::SerializePacket;
    let mut buffer = Vec::new();
    packets::OpCode::TunneledWorld.serialize(&mut buffer);
    1u8.serialize(&mut buffer);
    (raw_packet.len() as u32).serialize(&mut buffer);
    buffer.extend_from_slice(raw_packet);

    if raw_packet.len() >= 2
        && (raw_packet[0] == 0x4a || raw_packet[0] == 0x48)
        && raw_packet[1] == 0x00
    {
        let hex_full: Vec<String> = buffer.iter().map(|b| format!("{:02x}", b)).collect();
        crate::debug!(
            "    TunneledWorld wrap ({} bytes total, inner {} bytes, inner opcode 0x{:02x}): [{}]",
            buffer.len(),
            raw_packet.len(),
            raw_packet[0],
            hex_full.join(" ")
        );
    }

    buffer
}

#[derive(Debug)]
pub enum Broadcast {
    Single(u32, Vec<Vec<u8>>),
    Multi(Vec<u32>, Vec<Vec<u8>>),
}

#[non_exhaustive]
#[derive(Debug)]
pub enum ProcessPacketErrorType {
    ConstraintViolated,
    DeserializeError,
    SerializeError,
    UnknownOpCode,
    DatabaseError,
}

#[cfg_attr(test, derive(Debug))]
pub struct ProcessPacketError {
    backtrace: Backtrace,
    err_type: ProcessPacketErrorType,
    message: String,
}

impl ProcessPacketError {
    pub fn new(err_type: ProcessPacketErrorType, message: String) -> ProcessPacketError {
        ProcessPacketError {
            backtrace: Backtrace::capture(),
            err_type,
            message,
        }
    }
}

impl From<Error> for ProcessPacketError {
    fn from(err: Error) -> Self {
        ProcessPacketError::new(
            ProcessPacketErrorType::DeserializeError,
            format!("IO Error: {}", err),
        )
    }
}

impl From<ParseIntError> for ProcessPacketError {
    fn from(err: ParseIntError) -> Self {
        ProcessPacketError::new(
            ProcessPacketErrorType::DeserializeError,
            format!("Parse int error: {}", err),
        )
    }
}

impl From<DeserializePacketError> for ProcessPacketError {
    fn from(err: DeserializePacketError) -> Self {
        ProcessPacketError::new(
            ProcessPacketErrorType::DeserializeError,
            format!("Deserialize Error: {:?}", err),
        )
    }
}

impl Display for ProcessPacketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&format!(
            "{:?}: {}. Backtrace:\n{}",
            self.err_type, self.message, self.backtrace
        ))
    }
}

#[derive(Copy, Clone, Eq, PartialOrd, PartialEq, Ord, Sequence)]
pub enum TickableNpcSynchronization {
    Synchronized,
    Unsynchronized,
}

pub struct GameServer {
    categories: CategoryDefinitions,
    costs: BTreeMap<u32, CostEntry>,
    customizations: BTreeMap<u32, Customization>,
    customization_item_mappings: BTreeMap<u32, Vec<u32>>,
    default_sabers: BTreeMap<u32, DefaultSaber>,
    lock_enforcer_source: LockEnforcerSource,
    items: BTreeMap<u32, ItemDefinition>,
    item_classes: ItemClassDefinitions,
    item_groups: ItemGroupDefinitions,
    minigames: AllMinigameConfigs,
    mounts: BTreeMap<u32, MountConfig>,
    points_of_interest: BTreeMap<u32, (u8, PointOfInterestConfig)>,
    start_time: Instant,
    zone_templates: BTreeMap<u8, ZoneTemplate>,
    player_repositories: Option<PlayerRepositories>,
    player_sync_manager: PlayerSyncManager,
    profile_config: profile_config::ProfileConfig,
    session_validator: SessionValidator,

    marketplace_listings: Vec<MarketplaceListing>,
    marketplace_store_categories: Vec<MarketplaceCategoryRow>,
    marketplace_store_category_groups: Vec<MarketplaceCategoryGroupRow>,
    marketplace_item_groups_db: Vec<MarketplaceItemGroupRow>,
    marketplace_billboards: Vec<MarketplaceBillboardRow>,
    pets: BTreeMap<u32, PetConfigRow>,
    house_fixtures: BTreeMap<u32, HouseFixtureRow>,
}

fn item_group_definitions_from_db(rows: &[MarketplaceItemGroupRow]) -> Vec<ItemGroupDefinition> {
    rows.iter()
        .map(|r| ItemGroupDefinition {
            comment: serde::de::IgnoredAny,
            guid: r.group_guid,
            unknown2: r.unknown2,
            name_id: r.name_id,
            description_id: r.description_id,
            sort_order: r.sort_order as u32,
            icon_set_id: r.icon_set_id,
            category: r.category,
            page: r.page,
            unknown9: r.unknown9,
            unknown10: r.unknown10,
            unknown11: r.unknown11,
            unknown12: r.unknown12,
            unknown13: r.unknown13,
            unknown14: r.unknown14,
            unknown16: r.unknown16.clone(),
            unknown17: r.unknown17,
            items: r
                .members
                .iter()
                .map(|m| ItemGroupItem {
                    comment: serde::de::IgnoredAny,
                    guid: m.item_guid,
                    unknown: m.quantity,
                })
                .collect(),
        })
        .collect()
}

impl GameServer {
    pub fn new(config_dir: &Path) -> Result<Self, ConfigError> {
        let characters = GuidTable::new();
        let (templates, zones, points_of_interest) = load_zones(config_dir)?;
        let item_definitions = load_item_definitions(config_dir)?;
        Ok(GameServer {
            categories: load_categories(config_dir)?,

            costs: load_cost_map(&item_definitions, &[], &std::collections::HashSet::new())?,
            customizations: load_customizations(config_dir)?,
            customization_item_mappings: load_customization_item_mappings(config_dir)?,
            default_sabers: load_default_sabers(config_dir)?,
            lock_enforcer_source: LockEnforcerSource::from(characters, zones, GuidTable::new()),
            items: item_definitions,
            item_classes: load_item_classes(config_dir)?,

            item_groups: ItemGroupDefinitions {
                definitions: Vec::new(),
            },
            minigames: load_all_minigames(config_dir)?,
            mounts: load_mounts(config_dir)?,
            points_of_interest,
            start_time: Instant::now(),
            zone_templates: templates,
            player_repositories: None,
            player_sync_manager: PlayerSyncManager::new(),

            profile_config: profile_config::ProfileConfig::default(),
            session_validator: SessionValidator::new(true),

            marketplace_listings: Vec::new(),
            marketplace_store_categories: Vec::new(),
            marketplace_store_category_groups: Vec::new(),
            marketplace_item_groups_db: Vec::new(),
            marketplace_billboards: Vec::new(),
            pets: BTreeMap::new(),
            house_fixtures: BTreeMap::new(),
        })
    }

    pub async fn new_catalog_only(config_dir: &Path) -> Result<Self, ConfigError> {
        let characters = GuidTable::new();
        let (templates, zones, points_of_interest) = load_zones(config_dir)?;

        let persistence_config = crate::persistence::PersistenceConfig::load(config_dir)?;
        let api_client = crate::persistence::ApiClient::new(&persistence_config)?;
        info!(
            "Persistence API client configured (base_url = {})",
            persistence_config.base_url
        );

        let item_repo = ItemsRepository::new(api_client.clone());
        let item_class_repo = ItemClassesRepository::new(api_client.clone());
        let item_category_repo = ItemCategoriesRepository::new(api_client.clone());
        let customization_repo = CustomizationsRepository::new(api_client.clone());
        let mount_repo = MountsRepository::new(api_client.clone());

        let profile_cfg = profile_config::ProfileConfig::from_api(&api_client)
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;

        let sale_groups: std::collections::HashSet<u32> =
            crate::database::repositories::SalesRepository::new(api_client)
                .fetch_all()
                .await
                .map_err(|e| ConfigError::Database(e.to_string()))?
                .into_iter()
                .map(|s| s.item_group_guid)
                .collect();

        debug!("Loading items from database...");
        let item_definitions = item_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} items", item_definitions.len());
        debug!("Loading item classes from database...");
        let item_classes = item_class_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} item classes", item_classes.len());
        debug!("Loading categories from database...");
        let categories = item_category_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} categories", categories.len());
        debug!("Loading customizations from database...");
        let customizations = customization_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} customizations", customizations.len());
        debug!("Loading customization mappings from database...");
        let customization_item_mappings_raw = customization_repo
            .fetch_all_mappings()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!(
            "Loaded {} customization mappings",
            customization_item_mappings_raw.len()
        );
        debug!("Loading mounts from database...");
        let mounts = mount_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} mounts", mounts.len());

        let mut items_map = BTreeMap::new();
        for item in item_definitions {
            if let Some(previous_item) = items_map.insert(item.guid, item) {
                panic!("Two item definitions have ID {}", previous_item.guid);
            }
        }

        let mut item_classes_map = BTreeMap::new();
        for item_class in item_classes {
            if let Some(previous_class) = item_classes_map.insert(item_class.guid, item_class) {
                panic!("Two item class definitions have ID {}", previous_class.guid);
            }
        }

        let mut customizations_map = BTreeMap::new();
        for customization in customizations {
            if let Some(previous_customization) =
                customizations_map.insert(customization.guid, customization)
            {
                panic!(
                    "Two customization definitions have ID {}",
                    previous_customization.guid
                );
            }
        }

        let mut mounts_map = BTreeMap::new();
        for mount in mounts {
            let mount_id = mount.guid();
            if let Some(previous_mount) = mounts_map.insert(mount_id, mount) {
                panic!("Two mount definitions have ID {}", previous_mount.guid());
            }
        }

        let mut customization_item_mappings = BTreeMap::new();
        for (customization_guid, item_guid) in customization_item_mappings_raw {
            customization_item_mappings
                .entry(item_guid)
                .or_insert_with(Vec::new)
                .push(customization_guid);
        }

        let category_relations = item_category_repo
            .fetch_all_relations()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        let mut relations_vec = Vec::new();
        for (category_guid, item_guid) in category_relations {
            relations_vec.push(packets::reference_data::CategoryRelation {
                parent_guid: category_guid as i32,
                child_guid: item_guid as i32,
                comment: serde::de::IgnoredAny,
            });
        }

        Ok(GameServer {
            categories: CategoryDefinitions {
                definitions: categories,
                relations: relations_vec,
                comment: serde::de::IgnoredAny,
            },
            costs: load_cost_map(&items_map, &[], &sale_groups)?,
            customizations: customizations_map,
            customization_item_mappings,
            default_sabers: load_default_sabers(config_dir)?,
            lock_enforcer_source: LockEnforcerSource::from(characters, zones, GuidTable::new()),
            items: items_map,
            item_classes: ItemClassDefinitions {
                definitions: item_classes_map,
            },

            item_groups: ItemGroupDefinitions {
                definitions: Vec::new(),
            },
            minigames: load_all_minigames(config_dir)?,
            mounts: mounts_map,
            points_of_interest,
            start_time: Instant::now(),
            zone_templates: templates,
            player_repositories: None,
            player_sync_manager: PlayerSyncManager::new(),
            profile_config: profile_cfg,
            session_validator: SessionValidator::new(true),

            marketplace_listings: Vec::new(),
            marketplace_store_categories: Vec::new(),
            marketplace_store_category_groups: Vec::new(),
            marketplace_item_groups_db: Vec::new(),
            marketplace_billboards: Vec::new(),
            pets: BTreeMap::new(),
            house_fixtures: BTreeMap::new(),
        })
    }

    pub async fn new_with_api(config_dir: &Path) -> Result<Self, ConfigError> {
        let characters = GuidTable::new();
        let (mut templates, zones, points_of_interest) = load_zones(config_dir)?;

        let persistence_config = crate::persistence::PersistenceConfig::load(config_dir)?;
        let api_client = crate::persistence::ApiClient::new(&persistence_config)?;
        info!(
            "Persistence API client configured (base_url = {})",
            persistence_config.base_url
        );

        let item_repo = ItemsRepository::new(api_client.clone());
        let item_class_repo = ItemClassesRepository::new(api_client.clone());
        let item_category_repo = ItemCategoriesRepository::new(api_client.clone());
        let customization_repo = CustomizationsRepository::new(api_client.clone());
        let mount_repo = MountsRepository::new(api_client.clone());

        let marketplace_repo = MarketplaceRepository::new(api_client.clone());
        let marketplace_categories_repo = MarketplaceCategoriesRepository::new(api_client.clone());
        let marketplace_billboards_repo = MarketplaceBillboardsRepository::new(api_client.clone());
        let marketplace_item_groups_repo = MarketplaceItemGroupsRepository::new(api_client.clone());
        let pets_repo = PetsRepository::new(api_client.clone());
        let house_fixtures_repo = HouseFixturesRepository::new(api_client.clone());

        let sale_groups: std::collections::HashSet<u32> =
            crate::database::repositories::SalesRepository::new(api_client.clone())
                .fetch_all()
                .await
                .map_err(|e| ConfigError::Database(e.to_string()))?
                .into_iter()
                .map(|s| s.item_group_guid)
                .collect();

        let profile_cfg = profile_config::ProfileConfig::from_api(&api_client)
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;

        let player_repositories = PlayerRepositories::new(api_client.clone());

        debug!("Loading server data from database...");
        let item_definitions = item_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} items", item_definitions.len());

        let item_classes = item_class_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} item classes", item_classes.len());

        let mut categories = item_category_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} categories", categories.len());

        let customizations = customization_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} customizations", customizations.len());

        let customization_item_mappings_raw = customization_repo
            .fetch_all_mappings()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!(
            "Loaded {} customization mappings",
            customization_item_mappings_raw.len()
        );

        let mounts = mount_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        debug!("Loaded {} mounts", mounts.len());

        let mut items_map = BTreeMap::new();
        for item in item_definitions {
            if let Some(previous_item) = items_map.insert(item.guid, item) {
                panic!("Two item definitions have ID {}", previous_item.guid);
            }
        }

        let mut item_classes_map = BTreeMap::new();
        for item_class in item_classes {
            if let Some(previous_class) = item_classes_map.insert(item_class.guid, item_class) {
                panic!("Two item class definitions have ID {}", previous_class.guid);
            }
        }

        let mut customizations_map = BTreeMap::new();
        for customization in customizations {
            if let Some(previous_customization) =
                customizations_map.insert(customization.guid, customization)
            {
                panic!(
                    "Two customization definitions have ID {}",
                    previous_customization.guid
                );
            }
        }

        let mut mounts_map = BTreeMap::new();
        for mount in mounts {
            let mount_id = mount.guid();
            if let Some(previous_mount) = mounts_map.insert(mount_id, mount) {
                panic!("Two mount definitions have ID {}", previous_mount.guid());
            }
        }

        let mut customization_item_mappings = BTreeMap::new();
        for (customization_guid, item_guid) in customization_item_mappings_raw {
            customization_item_mappings
                .entry(item_guid)
                .or_insert_with(Vec::new)
                .push(customization_guid);
        }

        let category_relations = item_category_repo
            .fetch_all_relations()
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?;
        let mut relations_vec = Vec::new();
        for (category_guid, item_guid) in category_relations {
            relations_vec.push(packets::reference_data::CategoryRelation {
                parent_guid: category_guid as i32,
                child_guid: item_guid as i32,
                comment: serde::de::IgnoredAny,
            });
        }

        {
            use packets::reference_data::{CategoryDefinition, CategoryRelation};

            let empty_cats: &[(i32, u32, u32, i32)] = &[
                (2, 100, 1440, 2),
                (11, 54538, 424, 6),
                (64, 1232, 681, 59),
                (10001, 54537, 3805, 4),
                (78, 4885, 3069, 78),
            ];
            for &(guid, name_id, icon_set_id, sort_order) in empty_cats {
                if !categories.iter().any(|c| c.guid == guid) {
                    categories.push(CategoryDefinition {
                        comment: serde::de::IgnoredAny,
                        guid,
                        name_id,
                        icon_set_id,
                        sort_order,
                        visible: true,
                    });
                }
            }

            let empty_edges: &[(i32, i32)] = &[(-1, 2), (2, 11), (11, 64), (2, 10001), (10001, 78)];
            for &(parent_guid, child_guid) in empty_edges {
                if !relations_vec
                    .iter()
                    .any(|r| r.parent_guid == parent_guid && r.child_guid == child_guid)
                {
                    relations_vec.push(CategoryRelation {
                        comment: serde::de::IgnoredAny,
                        parent_guid,
                        child_guid,
                    });
                }
            }
            info!(
                "[STORE] Injected SC Item-Sets empty categories (Equipment>Weapons, \
                 Supplies>Consumables) so the Station Cash Item Sets view stays renderable"
            );
        }

        debug!("Player database ready - checking for default player...");

        if let Some(default_player) = player_repositories
            .player
            .get_by_name("BLASTER", "NICESHOT")
            .await
            .map_err(|e| ConfigError::Database(e.to_string()))?
        {
            debug!(
                "Default player 'BLASTER NICESHOT' found with GUID: {}",
                default_player.guid
            );
        } else {
            info!("Warning: Default player 'BLASTER NICESHOT' not found in database");
            info!("The default player is unavailable; check the persistence service");
        }

        let marketplace_listings = marketplace_repo
            .fetch_visible()
            .await
            .map_err(|e| ConfigError::Database(format!("Marketplace fetch failed: {}", e)))?;
        info!(
            "[STORE] Loaded {} VISIBLE marketplace listings",
            marketplace_listings.len()
        );

        let marketplace_store_categories = marketplace_categories_repo
            .fetch_all_categories()
            .await
            .map_err(|e| {
                ConfigError::Database(format!("MarketplaceCategories fetch failed: {}", e))
            })?;
        info!(
            "[STORE] Loaded {} marketplace categories",
            marketplace_store_categories.len()
        );

        let marketplace_store_category_groups = marketplace_categories_repo
            .fetch_all_groups()
            .await
            .map_err(|e| {
                ConfigError::Database(format!("MarketplaceCategoryGroups fetch failed: {}", e))
            })?;
        info!(
            "[STORE] Loaded {} marketplace category groups",
            marketplace_store_category_groups.len()
        );

        let marketplace_billboards = marketplace_billboards_repo
            .fetch_all_active()
            .await
            .map_err(|e| {
                ConfigError::Database(format!("MarketplaceBillboards fetch failed: {}", e))
            })?;
        info!(
            "[STORE] Loaded {} marketplace billboards",
            marketplace_billboards.len()
        );

        let marketplace_item_groups_db =
            marketplace_item_groups_repo
                .fetch_all()
                .await
                .map_err(|e| {
                    ConfigError::Database(format!("MarketplaceItemGroups fetch failed: {}", e))
                })?;
        info!(
            "[STORE] Loaded {} marketplace item groups (DB)",
            marketplace_item_groups_db.len()
        );

        let pets_rows = pets_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(format!("Pets fetch failed: {}", e)))?;
        info!("[STORE] Loaded {} pets", pets_rows.len());
        let mut pets_map = BTreeMap::new();
        for pet in pets_rows {
            if let Some(prev) = pets_map.insert(pet.guid, pet) {
                panic!("Two pet definitions have GUID {}", prev.guid);
            }
        }

        let fixture_rows = house_fixtures_repo
            .fetch_all()
            .await
            .map_err(|e| ConfigError::Database(format!("HouseFixtures fetch failed: {}", e)))?;
        info!("[STORE] Loaded {} house fixtures", fixture_rows.len());
        let mut house_fixtures_map = BTreeMap::new();
        for fixture in fixture_rows {
            if let Some(prev) = house_fixtures_map.insert(fixture.guid, fixture) {
                panic!("Two house fixture definitions have GUID {}", prev.guid);
            }
        }

        {
            let npcs_repo = crate::database::repositories::NpcsRepository::new(api_client.clone());
            let npc_template_rows = npcs_repo
                .fetch_templates()
                .await
                .map_err(|e| ConfigError::Database(format!("NpcTemplates fetch failed: {}", e)))?;
            let npc_spawn_rows = npcs_repo.fetch_spawn_points().await.map_err(|e| {
                ConfigError::Database(format!("NpcSpawnPoints fetch failed: {}", e))
            })?;
            info!(
                "[NPC] Loaded {} NPC templates, {} spawn points from database",
                npc_template_rows.len(),
                npc_spawn_rows.len()
            );

            let npc_templates_by_guid: BTreeMap<u32, _> = npc_template_rows
                .into_iter()
                .map(|row| (row.guid, row))
                .collect();

            for (index, spawn_row) in npc_spawn_rows.iter().enumerate() {
                let Some(template_row) = npc_templates_by_guid.get(&spawn_row.npc_template_guid)
                else {
                    info!(
                        "[NPC] Spawn point {} references unknown NPC template {}, skipping",
                        spawn_row.id, spawn_row.npc_template_guid
                    );
                    continue;
                };
                let zone_template_guid_u8 = spawn_row.zone_template_guid as u8;
                let Some(zone_template) = templates.get_mut(&zone_template_guid_u8) else {
                    info!(
                        "[NPC] Spawn point {} references unknown zone template {}, skipping",
                        spawn_row.id, spawn_row.zone_template_guid
                    );
                    continue;
                };
                zone_template.push_character_template(
                    handlers::hostile_npc::build_hostile_npc_template(
                        index as u16,
                        template_row,
                        spawn_row,
                    ),
                );
                info!(
                    "[NPC] Placed '{}' (template {}, hp {}) in zone {} at ({:.1}, {:.1}, {:.1})",
                    template_row.display_name,
                    template_row.guid,
                    template_row.max_health,
                    spawn_row.zone_template_guid,
                    spawn_row.pos_x,
                    spawn_row.pos_y,
                    spawn_row.pos_z
                );
            }
        }

        {
            let repo = crate::database::repositories::NpcsRepository::new(api_client.clone());
            let rows = repo.fetch_ambient_spawn_points().await
                .map_err(|e| ConfigError::Database(format!("Ambient NPC fetch failed: {e}")))?;
            let ambient = handlers::ambient_npc::build_templates(&rows)
                .map_err(|e| ConfigError::Database(format!("Ambient NPC catalog invalid: {e}")))?;
            for row in &rows {
                if !templates.contains_key(&(row.zone_template_guid as u8)) {
                    return Err(ConfigError::Database(format!("Ambient placement {} references unknown zone {}",row.id,row.zone_template_guid)));
                }
            }
            for (row, npc) in rows.iter().zip(ambient) {
                let zone = templates.get_mut(&(row.zone_template_guid as u8)).expect("Validated ambient zone");
                if let Some(index) = row.replaces_legacy_index {
                    if !zone.replace_legacy_ambient(index) {
                        return Err(ConfigError::Database(format!("Ambient placement {} cannot replace legacy index {}",row.id,index)));
                    }
                }
                zone.push_character_template(npc);
            }
            info!("[AMBIENT] Loaded {} non-combat placements from SQL", rows.len());
        }

        let costs = if marketplace_listings.is_empty() {
            info!(
                "[STORE] the marketplace catalog is empty - falling back to legacy cost map (item catalog cost + API sale groups)"
            );
            load_cost_map(&items_map, &[], &sale_groups)?
        } else {
            let mut costs = build_costs_from_marketplace(&marketplace_listings);
            info!(
                "[STORE]  Built costs map from {} Marketplace listings ({} unique item_guids)",
                marketplace_listings.len(),
                costs.len(),
            );

            let legacy_costs = load_cost_map(&items_map, &[], &sale_groups)?;
            let mut restored_customization_prices = 0usize;
            for item_guid in customization_item_mappings.keys() {
                if costs.contains_key(item_guid) {
                    continue;
                }
                if let Some(entry) = legacy_costs.get(item_guid) {
                    costs.insert(
                        *item_guid,
                        CostEntry {
                            base: entry.base,
                            members: entry.members,
                        },
                    );
                    restored_customization_prices += 1;
                }
            }
            info!(
                "[STORE]  Restored {} customization item prices from legacy catalog (the item's catalog cost)",
                restored_customization_prices,
            );

            costs
        };

        Ok(GameServer {
            categories: CategoryDefinitions {
                definitions: categories,
                relations: relations_vec,
                comment: serde::de::IgnoredAny,
            },
            costs,
            customizations: customizations_map,
            customization_item_mappings,
            default_sabers: load_default_sabers(config_dir)?,
            lock_enforcer_source: LockEnforcerSource::from(characters, zones, GuidTable::new()),
            items: items_map,
            item_classes: ItemClassDefinitions {
                definitions: item_classes_map,
            },

            item_groups: ItemGroupDefinitions {
                definitions: item_group_definitions_from_db(&marketplace_item_groups_db),
            },
            minigames: load_all_minigames(config_dir)?,
            mounts: mounts_map,
            points_of_interest,
            start_time: Instant::now(),
            zone_templates: templates,
            player_repositories: Some(player_repositories),
            player_sync_manager: PlayerSyncManager::new(),
            profile_config: profile_cfg,
            session_validator: SessionValidator::new(true),

            marketplace_listings,
            marketplace_store_categories,
            marketplace_store_category_groups,
            marketplace_item_groups_db,
            marketplace_billboards,
            pets: pets_map,
            house_fixtures: house_fixtures_map,
        })
    }

    pub fn player_repositories(&self) -> Option<&PlayerRepositories> {
        self.player_repositories.as_ref()
    }

    pub fn has_player_database(&self) -> bool {
        self.player_repositories.is_some()
    }

    pub fn player_sync_manager(&self) -> &PlayerSyncManager {
        &self.player_sync_manager
    }

    pub async fn sync_dirty_players(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let player_repos = match &self.player_repositories {
            Some(repos) => repos,
            None => return Ok(()),
        };

        let dirty_players = self.player_sync_manager.take_dirty_positions();

        if dirty_players.is_empty() {
            return Ok(());
        }

        debug!(
            "Syncing {} player positions and zones to database",
            dirty_players.len()
        );

        let position_updates: Vec<(u64, crate::game_server::packets::Pos, crate::game_server::packets::Pos, Option<i32>, Option<u64>)> =
            self.lock_enforcer().read_characters(|_| {
                handlers::lock_enforcer::CharacterLockRequest {
                    read_guids: dirty_players.iter().copied().collect(),
                    write_guids: Vec::new(),
                    character_consumer: move |_, characters_read, _, _| {
                        let mut updates = Vec::new();
                        for player_guid in &dirty_players {
                            if let Some(character) = characters_read.get(player_guid) {

                                let (pos, rot, zone_template, instance_guid) =
                                    Self::persisted_location(character);
                                debug!("Player {} - Zone template: {}, Instance: {}, Position: ({:.1}, {:.1}, {:.1})",
                                      player_guid, zone_template, instance_guid,
                                      pos.x, pos.y, pos.z);
                                updates.push((
                                    *player_guid,
                                    pos,
                                    rot,
                                    Some(zone_template as i32),
                                    Some(instance_guid)
                                ));
                            }
                        }
                        updates
                    },
                }
            });

        for (player_guid, pos, rot, zone_template, instance_guid) in position_updates {
            let location_data = crate::database::repositories::PlayerLocationData {
                player_guid,
                pos_x: pos.x,
                pos_y: pos.y,
                pos_z: pos.z,
                pos_w: pos.w,
                rot_x: rot.x,
                rot_y: rot.y,
                rot_z: rot.z,
                rot_w: rot.w,
                current_zone: zone_template,
                instance_guid,
            };
            if let Err(e) = player_repos.location.update(&location_data).await {
                info!("Failed to sync location for player {}: {}", player_guid, e);

                self.player_sync_manager.mark_position_dirty(player_guid);
            }
        }

        self.player_sync_manager.update_last_sync();

        Ok(())
    }

    pub fn authenticate(&self, data: Vec<u8>) -> Result<(u32, String, String), ProcessPacketError> {
        let mut cursor = Cursor::new(&data[..]);
        let raw_op_code = cursor.read_u16::<LittleEndian>()?;

        match OpCode::try_from(raw_op_code) {
            Ok(op_code) => match op_code {
                OpCode::LoginRequest => {
                    let login_packet: LoginRequest = DeserializePacket::deserialize(&mut cursor)?;
                    let client_guid = shorten_player_guid(login_packet.guid)?;

                    let resolved_guid =
                        self.resolve_session_guid(client_guid, &login_packet.ticket)?;
                    Ok((resolved_guid, login_packet.version, login_packet.ticket))
                }
                _ => Err(ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!(
                        "Client tried to log in without a login request (opcode {}, {} bytes)",
                        raw_op_code,
                        data.len()
                    ),
                )),
            },
            Err(_) => Err(ProcessPacketError::new(
                ProcessPacketErrorType::UnknownOpCode,
                format!("Unknown op code at login: {}", raw_op_code),
            )),
        }
    }

    fn resolve_session_guid(
        &self,
        client_guid: u32,
        ticket: &str,
    ) -> Result<u32, ProcessPacketError> {
        if ticket.is_empty() || ticket.len() > 256 {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                "Invalid login ticket".to_string(),
            ));
        }
        let Some(player_repos) = self.player_repositories() else {
            return verified_login_guid(None);
        };

        let lookup = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(&*crate::DB_RUNTIME)
            .map_err(|e| {
                ProcessPacketError::new(
                    ProcessPacketErrorType::ConstraintViolated,
                    format!("Failed to create Tokio runtime for session lookup: {}", e),
                )
            })?
            .block_on(player_repos.session.lookup_player_by_ticket(ticket));

        let resolved = verified_login_guid(Some(lookup))?;
        if resolved != client_guid {
            debug!("Session identity differs from the supplied player identity; using the verified identity");
        }
        Ok(resolved)
    }

    pub fn log_in(
        &self,
        sender: u32,
        ticket: Option<String>,
    ) -> Result<Vec<Broadcast>, ProcessPacketError> {
        log_in(sender, self, ticket)
    }

    pub fn log_out(&self, sender: u32) -> Result<Vec<Broadcast>, ProcessPacketError> {
        self.flush_player_position(sender);

        self.session_validator.unregister_client(sender);
        Ok(log_out(sender, self))
    }

    fn flush_player_position(&self, sender: u32) {
        if !self.has_player_database() {
            return;
        }
        let Some(player_repos) = self.player_repositories() else {
            return;
        };
        let guid = player_guid(sender);

        let location_data: Option<crate::database::repositories::PlayerLocationData> = self
            .lock_enforcer()
            .read_characters(|_| handlers::lock_enforcer::CharacterLockRequest {
                read_guids: vec![guid],
                write_guids: Vec::new(),
                character_consumer: move |_, characters_read, _, _| {
                    characters_read.get(&guid).map(|character| {
                        let (pos, rot, zone_template, instance_guid) =
                            Self::persisted_location(character);
                        crate::database::repositories::PlayerLocationData {
                            player_guid: guid,
                            pos_x: pos.x,
                            pos_y: pos.y,
                            pos_z: pos.z,
                            pos_w: pos.w,
                            rot_x: rot.x,
                            rot_y: rot.y,
                            rot_z: rot.z,
                            rot_w: rot.w,
                            current_zone: Some(zone_template as i32),
                            instance_guid: Some(instance_guid),
                        }
                    })
                },
            });

        if let Some(location_data) = location_data {
            let rt = &*crate::DB_RUNTIME;
            if let Err(e) = rt.block_on(player_repos.location.update(&location_data)) {
                info!(
                    "Failed to flush position on logout for player {}: {}",
                    guid, e
                );
            }
        }
    }

    fn persisted_location(
        character: &Character,
    ) -> (
        crate::game_server::packets::Pos,
        crate::game_server::packets::Pos,
        u8,
        u64,
    ) {
        if let CharacterType::Player(player) = &character.stats.character_type {
            if player.minigame_status.is_some() {
                let template = player.previous_location.template_guid;
                return (
                    player.previous_location.pos,
                    player.previous_location.rot,
                    template,
                    zone_instance_guid(0, template),
                );
            }
        }
        let instance_guid = character.stats.instance_guid;
        (
            character.stats.pos,
            character.stats.rot,
            zone_template_guid(instance_guid),
            instance_guid,
        )
    }

    pub fn enqueue_tickable_chunks(
        &self,
        synchronization: TickableNpcSynchronization,
        chunks_enqueue: Sender<(u64, Chunk, TickableNpcSynchronization)>,
    ) -> usize {
        enqueue_tickable_chunks(self, synchronization, chunks_enqueue)
    }

    pub fn tick_single_chunk(
        &self,
        now: Instant,
        instance_guid: u64,
        chunk: Chunk,
        synchronization: TickableNpcSynchronization,
    ) -> Vec<Broadcast> {
        tick_single_chunk(self, now, instance_guid, chunk, synchronization)
    }

    pub fn tick_matchmaking_groups(&self) -> Vec<Broadcast> {
        tick_matchmaking_groups(self)
    }

    pub fn tick_hostile_npcs(&self, now: Instant) -> Vec<Broadcast> {
        handlers::hostile_npc::tick_hostile_npcs(self, now)
    }

    pub fn enqueue_tickable_minigames(
        &self,
        minigames_enqueue: Sender<MinigameMatchmakingGroup>,
    ) -> usize {
        enqueue_tickable_minigames(self, minigames_enqueue)
    }

    pub fn tick_minigame(
        &self,
        now: Instant,
        minigame_group: MinigameMatchmakingGroup,
    ) -> Vec<Broadcast> {
        tick_minigame(self, now, minigame_group)
    }

    pub fn process_packet(
        &self,
        sender: u32,
        data: Vec<u8>,
    ) -> Result<Vec<Broadcast>, ProcessPacketError> {
        let mut broadcasts = Vec::new();
        let mut cursor = Cursor::new(&data[..]);

        let packet_preview: Vec<u8> = data.iter().take(48).cloned().collect();

        let raw_op_code = match cursor.read_u16::<LittleEndian>() {
            Ok(code) => code,
            Err(e) => {
                info!(
                    " Failed to read opcode from packet: {:?}, data: {:x?}",
                    e, packet_preview
                );
                return Err(e.into());
            }
        };

        match OpCode::try_from(raw_op_code) {
            Ok(OpCode::TunneledClient)
            | Ok(OpCode::TunneledWorld)
            | Ok(OpCode::UpdatePlayerPosition)
            | Ok(OpCode::UpdatePlayerCamera)
            | Ok(OpCode::GameTimeSync)
            | Ok(OpCode::LobbyGameDefinition)
            | Ok(OpCode::ClientMetrics)
            | Ok(OpCode::ClientLog) => {}
            Ok(known) => info!(
                " [PKT] op={:?} (0x{:02x}) {} bytes: {:02x?}",
                known,
                raw_op_code,
                data.len(),
                packet_preview
            ),
            Err(_) => info!(
                " [PKT] UNKNOWN op=0x{:02x} ({}) {} bytes: {:02x?}",
                raw_op_code,
                raw_op_code,
                data.len(),
                packet_preview
            ),
        }

        match OpCode::try_from(raw_op_code) {
            Ok(op_code) => match op_code {
                OpCode::TunneledClient => {
                    let packet: TunneledPacket<Vec<u8>> =
                        DeserializePacket::deserialize(&mut cursor)?;
                    broadcasts.append(&mut self.process_packet(sender, packet.inner)?);
                }
                OpCode::TunneledWorld => {
                    let packet: TunneledWorldPacket<Vec<u8>> =
                        DeserializePacket::deserialize(&mut cursor)?;
                    broadcasts.append(&mut self.process_packet(sender, packet.inner)?);
                }
                OpCode::ClientIsDoneLoading => {
                    debug!(" ClientIsDoneLoading received from player {}", sender);

                    if let Some(player_repos) = self.player_repositories() {
                        if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(
                            &*crate::DB_RUNTIME,
                        ) {
                            let player_guid_val = sender as u64;

                            match rt.block_on(player_repos.friends.get_friends(player_guid_val)) {
                                Ok(friends) => {
                                    if !friends.is_empty() {
                                        debug!(" Sending {} friends via AddAcquaintancePacket after ClientIsDoneLoading", friends.len());

                                        let friend_entries: Vec<
                                            packets::social_system::FriendEntry,
                                        > = friends
                                            .iter()
                                            .map(|f| {
                                                let online_status =
                                                    if handlers::uchat_handler::ONLINE_PLAYERS
                                                        .is_online(f.friend_guid)
                                                    {
                                                        1u8
                                                    } else {
                                                        0u8
                                                    };

                                                packets::social_system::FriendEntry {
                                                    friend_guid: f.friend_guid as u32,
                                                    friend_name: f.friend_name.clone(),
                                                    online_status,
                                                    location: if online_status == 1 {
                                                        "Online".to_string()
                                                    } else {
                                                        "Offline".to_string()
                                                    },
                                                    world_id: 0,
                                                    x_location: 0.0,
                                                    z_location: 0.0,
                                                }
                                            })
                                            .collect();

                                        let friends_datasource =
                                            packets::social_system::FriendsListDataSource {
                                                friends: friend_entries,
                                            };

                                        let friend_packets =
                                            friends_datasource.serialize_as_separate_packets();
                                        let packet_count = friend_packets.len();
                                        for packet in friend_packets {
                                            let wrapped = wrap_in_tunneled_client(&packet);
                                            broadcasts
                                                .push(Broadcast::Single(sender, vec![wrapped]));
                                        }

                                        debug!("  Sent {} friends list packets after ClientIsDoneLoading (wrapped in TunneledClient)", packet_count);
                                    } else {
                                        debug!(" No friends found for player {} after ClientIsDoneLoading", sender);
                                    }
                                }
                                Err(e) => {
                                    info!("  Failed to load friends after ClientIsDoneLoading: {:?}", e);
                                }
                            }
                        }
                    } else {
                        debug!(" No player database available, skipping friends list for ClientIsDoneLoading");
                    }

                    {
                        use packets::player_update::{NameplateImage, NameplateImageId};
                        let active = self
                            .player_repositories()
                            .and_then(|repos| {
                                let rt = &*crate::DB_RUNTIME;
                                rt.block_on(repos.player.get_by_guid(player_guid(sender)))
                                    .ok()
                                    .flatten()
                            })
                            .map(|p| match p.active_battle_class as u32 {
                                0 => 1,
                                other => other,
                            })
                            .unwrap_or(1);
                        broadcasts.push(Broadcast::Single(
                            sender,
                            vec![GamePacket::serialize(&TunneledPacket {
                                unknown1: true,
                                inner: GamePacket::serialize(&NameplateImageId {
                                    image_id: NameplateImage::from_battle_class_guid(active),
                                    guid: player_guid(sender),
                                }),
                            })],
                        ));
                        info!(
                            "[BATTLE-CLASS]  Sent post-load NameplateImageId for active class {}",
                            active
                        );
                    }
                }
                OpCode::ClientIsReady => {
                    let mut sender_only_packets = Vec::new();

                    self.lock_enforcer()
                        .write_characters(|characters_table_write_handle, _| {
                            characters_table_write_handle.update_value_indices(
                                player_guid(sender),
                                |possible_character_write_handle, _| {
                                    let Some(character_write_handle) =
                                        possible_character_write_handle
                                    else {
                                        return Err(ProcessPacketError::new(
                                            ProcessPacketErrorType::ConstraintViolated,
                                            format!(
                                                "Player {} sent ready packet but does not exist",
                                                sender
                                            ),
                                        ));
                                    };

                                    let CharacterType::Player(ref mut player) =
                                        &mut character_write_handle.stats.character_type
                                    else {
                                        return Err(ProcessPacketError::new(
                                            ProcessPacketErrorType::ConstraintViolated,
                                            format!(
                                            "Character {} sent ready packet but is not a player",
                                            player_guid(sender)
                                        ),
                                        ));
                                    };

                                    if let Some(minigame_status) = &mut player.minigame_status {
                                        broadcasts.append(
                                            &mut create_active_minigame_if_uncreated(
                                                sender,
                                                self.minigames(),
                                                minigame_status,
                                            )?,
                                        );
                                    }

                                    if player.first_load {
                                        let welcome_screen = TunneledPacket {
                                            unknown1: true,
                                            inner: WelcomeScreen {
                                                show_ui: true,
                                                unknown1: vec![],
                                                unknown2: vec![],
                                                unknown3: 0,
                                                unknown4: 0,
                                            },
                                        };
                                        sender_only_packets
                                            .push(GamePacket::serialize(&welcome_screen));

                                        let minigame_definitions = TunneledPacket {
                                            unknown1: true,
                                            inner: GamePacket::serialize(
                                                &self.minigames.definitions(),
                                            ),
                                        };
                                        sender_only_packets
                                            .push(GamePacket::serialize(&minigame_definitions));
                                        match handlers::daily::load_status(sender, self) {
                                            Ok(status) => sender_only_packets.extend(handlers::daily::daily_packets(&status)),
                                            Err(e) => info!("[DAILY] Eligibility unavailable for player {}: {}", sender, e),
                                        }
                                    }

                                    player.ready = true;
                                    player.first_load = false;
                                    Ok(())
                                },
                            )
                        })?;

                    sender_only_packets.push(
                        crate::game_server::handlers::profile::build_social_profile_info_packet(
                            sender, self,
                        ),
                    );

                    if let Some(player_repos) = self.player_repositories() {
                        if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(
                            &*crate::DB_RUNTIME,
                        ) {
                            match rt.block_on(
                                player_repos
                                    .minigame_scores
                                    .get_player_scores(player_guid(sender)),
                            ) {
                                Ok(rows) if !rows.is_empty() => {
                                    use crate::game_server::packets::minigame_leaderboard::{
                                        GameTopScoreEntry, SocialPacketHighScoreUpdate,
                                    };
                                    let player_name = self
                                        .lock_enforcer()
                                        .write_characters(|characters, _| {
                                            use crate::game_server::handlers::guid::GuidTableIndexer;
                                            characters
                                                .get(player_guid(sender))
                                                .map(|c| {
                                                    c.read()
                                                        .stats
                                                        .name
                                                        .clone()
                                                        .unwrap_or_else(|| {
                                                            format!("Player_{}", sender)
                                                        })
                                                })
                                                .unwrap_or_else(|| format!("Player_{}", sender))
                                        });

                                    debug!(
                                        "[MINIGAME-SCORE]  ClientIsReady: re-sending {} \
                                         SocialPacketHighScoreUpdate(s) for player_guid={} \
                                         AFTER MinigameDefinitions",
                                        rows.len(),
                                        player_guid(sender)
                                    );

                                    for row in &rows {
                                        let packet = SocialPacketHighScoreUpdate {
                                            entry: GameTopScoreEntry {
                                                player_guid: player_guid(sender),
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
                                            "[MINIGAME-SCORE]  (post-MinigameDefinitions) \
                                             SocialPacketHighScoreUpdate stage_guid={} score={} \
                                             times_played={} rank={} ({} raw, {} wrapped)",
                                            row.minigame_id,
                                            row.high_score,
                                            row.times_played,
                                            row.personal_rank,
                                            raw.len(),
                                            wrapped.len()
                                        );
                                        sender_only_packets.push(wrapped);
                                    }
                                }
                                Ok(_) => {}
                                Err(e) => {
                                    info!(
                                        "[MINIGAME-SCORE]  ClientIsReady DB error loading \
                                         player scores for re-send: {}",
                                        e
                                    );
                                }
                            }
                        }
                    }

                    sender_only_packets.append(&mut send_points_of_interest(self));

                    let categories = TunneledPacket {
                        unknown1: true,
                        inner: GamePacket::serialize(&self.categories),
                    };
                    sender_only_packets.push(GamePacket::serialize(&categories));

                    let item_groups = TunneledPacket {
                        unknown1: true,
                        inner: GamePacket::serialize(&self.item_groups),
                    };
                    sender_only_packets.push(GamePacket::serialize(&item_groups));

                    let client_profile_data_packet =
                        handlers::reference_data::build_client_profile_data();
                    let client_profile_data = TunneledPacket {
                        unknown1: true,
                        inner: GamePacket::serialize(&client_profile_data_packet),
                    };
                    sender_only_packets.push(GamePacket::serialize(&client_profile_data));
                    info!(
                        "[BATTLE-CLASS]  Sent ReferenceData type 3 (ClientProfileData) with {} profiles",
                        client_profile_data_packet.definitions.len()
                    );

                    {
                        use packets::client_update::{ProfileStatusEntry, ProfilesStatus};
                        let mut owned: Vec<i32> = Vec::new();
                        if let Some(repos) = self.player_repositories() {
                            let rt = &*crate::DB_RUNTIME;
                            match rt.block_on(
                                repos
                                    .battle_classes
                                    .get_owned_class_ids(player_guid(sender)),
                            ) {
                                Ok(ids) => owned = ids,
                                Err(e) => debug!(
                                    "[BATTLE-CLASS] failed to load owned classes for {}: {}",
                                    sender, e
                                ),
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
                        let wrapped = TunneledPacket {
                            unknown1: true,
                            inner: GamePacket::serialize(&profiles_status),
                        };
                        sender_only_packets.push(GamePacket::serialize(&wrapped));
                        info!(
                            "[BATTLE-CLASS]  Sent ProfilesStatus unlocking classes {:?}",
                            owned
                        );
                    }

                    {
                        use packets::player_update::{NameplateImage, NameplateImageId};
                        let active = self
                            .player_repositories()
                            .and_then(|repos| {
                                let rt = &*crate::DB_RUNTIME;
                                rt.block_on(repos.player.get_by_guid(player_guid(sender)))
                                    .ok()
                                    .flatten()
                            })
                            .map(|p| match p.active_battle_class as u32 {
                                0 => 1,
                                other => other,
                            })
                            .unwrap_or(1);
                        let nameplate = TunneledPacket {
                            unknown1: true,
                            inner: GamePacket::serialize(&NameplateImageId {
                                image_id: NameplateImage::from_battle_class_guid(active),
                                guid: player_guid(sender),
                            }),
                        };
                        sender_only_packets.push(GamePacket::serialize(&nameplate));
                        info!(
                            "[BATTLE-CLASS]  Sent login NameplateImageId for active class {}",
                            active
                        );
                    }

                    let store_items = TunneledPacket {
                        unknown1: true,
                        inner: GamePacket::serialize(&StoreItemList::from(&self.costs)),
                    };
                    sender_only_packets.push(GamePacket::serialize(&store_items));

                    use crate::game_server::handlers::purchase::{
                        build_billboards, build_store_categories, build_store_category_groups,
                        build_store_item_groups,
                    };
                    use crate::game_server::packets::purchase::EnableMarketplace;

                    sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: EnableMarketplace { enabled: true },
                    }));
                    sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: build_store_categories(self.marketplace_store_categories()),
                    }));
                    sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                        unknown1: true,
                        inner: build_store_category_groups(
                            self.marketplace_store_category_groups(),
                        ),
                    }));

                    if !self.marketplace_item_groups_db().is_empty() {
                        sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: build_store_item_groups(self.marketplace_item_groups_db()),
                        }));
                    }
                    if !self.marketplace_billboards().is_empty() {
                        sender_only_packets.push(GamePacket::serialize(&TunneledPacket {
                            unknown1: true,
                            inner: build_billboards(self.marketplace_billboards()),
                        }));
                    }
                    debug!(
                        "[STORE]  ClientIsReady proactive push: EnableMarketplace + \
                         StoreCategories({}) + StoreCategoryGroups({}) + StoreItemGroups({}) + \
                         Billboards({}) -> sender {}",
                        self.marketplace_store_categories().len(),
                        self.marketplace_store_category_groups().len(),
                        self.marketplace_item_groups_db().len(),
                        self.marketplace_billboards().len(),
                        sender,
                    );

                    let mut character_broadcasts = self.lock_enforcer().read_characters(|characters_table_read_handle| {
                        let possible_index = characters_table_read_handle.index1(player_guid(sender));
                        let character_diffs = possible_index.map(|(_, instance_guid, chunk)| ZoneInstance::diff_character_guids(
                            instance_guid,
                            Character::MIN_CHUNK,
                            chunk,
                            characters_table_read_handle,
                            player_guid(sender)
                        ))
                            .unwrap_or_default();

                        let read_character_guids: Vec<u64> = character_diffs.character_diffs_for_moved_character.keys().copied().collect();
                        CharacterLockRequest {
                            read_guids: read_character_guids,
                            write_guids: vec![player_guid(sender)],
                            character_consumer: move |characters_table_read_handle, characters_read, mut characters_write, minigame_data_lock_enforcer| {
                                let Some((_, instance_guid, chunk)) = possible_index else {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} sent a ready packet but is not in any zone",
                                        sender)));
                                };

                                let zones_lock_enforcer: ZoneLockEnforcer = minigame_data_lock_enforcer.into();
                                zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                                    read_guids: vec![instance_guid],
                                    write_guids: Vec::new(),
                                    zone_consumer: |_, zones_read, _| {
                                        let Some(zone) = zones_read.get(&instance_guid) else {
                                            return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} sent a ready packet from unknown zone {}",
                                                sender, instance_guid)));
                                        };

                                        let mut sender_only_character_packets = zone.send_self_on_client_ready();

                                        let stats = TunneledPacket {
                                            unknown1: true,
                                            inner: Stats {
                                                stats: vec![
                                                    Stat {
                                                        id: StatId::Speed,
                                                        multiplier: 1,
                                                        value1: 0.0,
                                                        value2: zone.speed,
                                                    },
                                                    Stat {
                                                        id: StatId::PowerRegen,
                                                        multiplier: 1,
                                                        value1: 0.0,
                                                        value2: 1.0,
                                                    },
                                                    Stat {
                                                        id: StatId::PowerRegen,
                                                        multiplier: 1,
                                                        value1: 0.0,
                                                        value2: 1.0,
                                                    },
                                                    Stat {
                                                        id: StatId::GravityMultiplier,
                                                        multiplier: 1,
                                                        value1: 0.0,
                                                        value2: zone.gravity_multiplier,
                                                    },
                                                    Stat {
                                                        id: StatId::JumpHeightMultiplier,
                                                        multiplier: 1,
                                                        value1: 0.0,
                                                        value2: zone.jump_height_multiplier,
                                                    },
                                                ],
                                            },
                                        };
                                        sender_only_character_packets.push(GamePacket::serialize(&stats));

                                        let (player_hp, player_max_hp) = characters_write
                                            .get(&player_guid(sender))
                                            .and_then(|character| {
                                                match &character.stats.character_type {
                                                    CharacterType::Player(player) => {
                                                        Some((player.hp, player.max_hp))
                                                    }
                                                    _ => None,
                                                }
                                            })
                                            .unwrap_or((
                                                handlers::character::Player::DEFAULT_MAX_HP,
                                                handlers::character::Player::DEFAULT_MAX_HP,
                                            ));
                                        let health = TunneledPacket {
                                            unknown1: true,
                                            inner: Health {
                                                current: player_hp.max(0) as u32,
                                                max: player_max_hp.max(0) as u32,
                                            },
                                        };
                                        sender_only_character_packets.push(GamePacket::serialize(&health));

                                        let power = TunneledPacket {
                                            unknown1: true,
                                            inner: Power {
                                                current: 300,
                                                max: 300,
                                            },
                                        };
                                        sender_only_character_packets.push(GamePacket::serialize(&power));

                                        let mut character_broadcasts = Vec::new();

                                        let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender)) else {
                                            return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Unknown player {} sent a ready packet", sender)));
                                        };

                                        character_write_handle.stats.speed.base = zone.speed;
                                        character_write_handle.stats.jump_height_multiplier.base = zone.jump_height_multiplier;

                                        let mut global_packets = character_write_handle.stats.add_packets(false, self.mounts(), self.items(), self.customizations());
                                        let wield_type = TunneledPacket {
                                            unknown1: true,
                                            inner: UpdateWieldType {
                                                guid: player_guid(sender),
                                                wield_type: character_write_handle.stats.wield_type(),
                                            },
                                        };
                                        global_packets.push(GamePacket::serialize(&wield_type));

                                        if let CharacterType::Player(player) = &character_write_handle.stats.character_type {
                                            sender_only_character_packets.push(GamePacket::serialize(&TunneledPacket {
                                                unknown1: true,
                                                inner: InitCustomizations {
                                                    customizations: customizations_from_guids(player.customizations.values().cloned(), self.customizations()),
                                                },
                                            }));

                                            if let Some(battle_class) = player.battle_classes.get(&player.active_battle_class) {
                                                character_broadcasts.append(&mut update_saber_tints(
                                                    sender,
                                                    characters_table_read_handle,
                                                    instance_guid,
                                                    chunk,
                                                    &battle_class.items,
                                                    player.active_battle_class,
                                                    character_write_handle.stats.wield_type(),
                                                    self
                                                ));
                                            }
                                        }

                                        let all_players_nearby = ZoneInstance::all_players_nearby(chunk, instance_guid, characters_table_read_handle);
                                        character_broadcasts.push(Broadcast::Multi(all_players_nearby, global_packets));

                                        character_broadcasts.push(Broadcast::Single(sender, sender_only_character_packets));
                                        character_broadcasts.append(&mut ZoneInstance::diff_character_broadcasts(player_guid(sender), character_diffs, &characters_read, self.mounts(), self.items(), self.customizations()));

                                        Ok(character_broadcasts)
                                    },
                                })
                            },
                        }
                    })?;
                    broadcasts.append(&mut character_broadcasts);

                    sender_only_packets.append(&mut make_test_nameplate_image(sender));

                    const IMMEDIATE_FIXTURE_PACKETS: usize = 150;
                    let fixture_pkts = self.lock_enforcer().read_characters(|_| {
                        CharacterLockRequest {
                            read_guids: Vec::new(),
                            write_guids: Vec::new(),
                            character_consumer:
                                |characters_table_read_handle, _, _, minigame_data_lock_enforcer| {
                                    let Some((_, instance_guid, _)) =
                                        characters_table_read_handle.index1(player_guid(sender))
                                    else {
                                        return Ok(Vec::new());
                                    };
                                    let zones_lock_enforcer: ZoneLockEnforcer =
                                        minigame_data_lock_enforcer.into();
                                    zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                                        read_guids: vec![instance_guid],
                                        write_guids: Vec::new(),
                                        zone_consumer: |_, zones_read, _| {
                                            let packets: Vec<Vec<u8>> = zones_read
                                                .get(&instance_guid)
                                                .map(|zone| fixture_spawn_packets_for_zone(&zone))
                                                .unwrap_or_default();
                                            Ok::<Vec<Vec<u8>>, ProcessPacketError>(packets)
                                        },
                                    })
                                },
                        }
                    })?;
                    if fixture_pkts.len() <= IMMEDIATE_FIXTURE_PACKETS {
                        sender_only_packets.extend(fixture_pkts);
                    } else {
                        let mut imm = Vec::with_capacity(IMMEDIATE_FIXTURE_PACKETS);
                        let mut ovf =
                            Vec::with_capacity(fixture_pkts.len() - IMMEDIATE_FIXTURE_PACKETS);
                        for (i, pkt) in fixture_pkts.into_iter().enumerate() {
                            if i < IMMEDIATE_FIXTURE_PACKETS {
                                imm.push(pkt);
                            } else {
                                ovf.push(pkt);
                            }
                        }
                        sender_only_packets.extend(imm);
                        enqueue_fixture_packets(sender, ovf);
                    }

                    let zone_details_done = TunneledPacket {
                        unknown1: true,
                        inner: ZoneDetailsDone {},
                    };
                    sender_only_packets.push(GamePacket::serialize(&zone_details_done));

                    let preload_characters_done = TunneledPacket {
                        unknown1: true,
                        inner: PreloadCharactersDone { unknown1: false },
                    };
                    sender_only_packets.push(GamePacket::serialize(&preload_characters_done));

                    broadcasts.push(Broadcast::Single(sender, sender_only_packets));
                }
                OpCode::GameTimeSync => {
                    let sender_guid = player_guid(sender);
                    self.lock_enforcer()
                        .read_characters(|_| CharacterLockRequest {
                            read_guids: vec![],
                            write_guids: vec![],
                            character_consumer:
                                |characters_table_read_handle, _, _, minigame_data_lock_enforcer| {
                                    let Some((_, instance_guid, _)) =
                                        characters_table_read_handle.index1(sender_guid)
                                    else {
                                        return Err(ProcessPacketError::new(
                                            ProcessPacketErrorType::ConstraintViolated,
                                            format!("Couldn't sync time for player {} because they are not in any zone", sender_guid)
                                        ));
                                    };

                                    let zones_lock_enforcer: ZoneLockEnforcer =
                                        minigame_data_lock_enforcer.into();
                                    zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                                        read_guids: vec![instance_guid],
                                        write_guids: vec![],
                                        zone_consumer: |_, zones_read, _| {
                                            let Some(zone_read_handle) = zones_read.get(&instance_guid) else {
                                                return Err(ProcessPacketError::new(
                                                    ProcessPacketErrorType::ConstraintViolated,
                                                    format!("Couldn't sync time for player {} because their instance {} does not exist", sender_guid, instance_guid)
                                                ));
                                            };

                                            let game_time_sync = TunneledPacket {
                                                unknown1: true,
                                                inner: make_game_time_sync(
                                                    zone_read_handle.seconds_per_day,
                                                ),
                                            };

                                            broadcasts.push(Broadcast::Single(
                                                sender,
                                                vec![GamePacket::serialize(&game_time_sync)],
                                            ));

                                            Ok::<(), ProcessPacketError>(())
                                        },
                                    })
                                },
                        })?;
                }
                OpCode::Command => {
                    broadcasts.append(&mut process_command(self, sender, &mut cursor)?);
                }
                OpCode::UpdatePlayerPosition => {
                    let mut pos_update: UpdatePlayerPosition =
                        DeserializePacket::deserialize(&mut cursor)?;

                    pos_update.guid = player_guid(sender);
                    let new_pos = pos_update.pos();
                    let new_rot = pos_update.rot();
                    broadcasts.append(&mut ZoneInstance::move_character(pos_update, false, self)?);

                    broadcasts.append(&mut broadcast_pet_follow(sender, new_pos, new_rot, self)?);
                }
                OpCode::PlayerJump => {
                    let mut player_jump: PlayerJump = DeserializePacket::deserialize(&mut cursor)?;

                    player_jump.pos_update.guid = player_guid(sender);
                    let new_pos = player_jump.pos();
                    let new_rot = player_jump.rot();
                    broadcasts.append(&mut ZoneInstance::move_character(player_jump, false, self)?);
                    broadcasts.append(&mut broadcast_pet_follow(sender, new_pos, new_rot, self)?);
                }
                OpCode::UpdatePlayerPlatformPosition => {
                    let mut platform_pos_update: UpdatePlayerPlatformPosition =
                        DeserializePacket::deserialize(&mut cursor)?;

                    platform_pos_update.pos_update.guid = player_guid(sender);
                    let new_pos = platform_pos_update.pos();
                    let new_rot = platform_pos_update.rot();
                    broadcasts.append(&mut ZoneInstance::move_character(
                        platform_pos_update,
                        false,
                        self,
                    )?);
                    broadcasts.append(&mut broadcast_pet_follow(sender, new_pos, new_rot, self)?);
                }
                OpCode::UpdatePlayerCamera => {}
                OpCode::WorldTeleportRequest => {
                    let request: packets::zone::WorldTeleportRequest =
                        DeserializePacket::deserialize(&mut cursor)?;
                    let target_guid = request.target_player_guid;

                    info!(
                        "[TELEPORT] Player {} requested teleport to player {}",
                        sender, target_guid
                    );

                    let target_info =
                        self.lock_enforcer()
                            .read_characters(|_| CharacterLockRequest {
                                read_guids: vec![player_guid(target_guid as u32)],
                                write_guids: Vec::new(),
                                character_consumer: |_, characters_read, _, _| {
                                    let target_key = player_guid(target_guid as u32);
                                    let Some(character) = characters_read.get(&target_key) else {
                                        info!(
                                            "[TELEPORT] Target player {} not found (offline?)",
                                            target_guid
                                        );
                                        return Ok::<
                                            Option<(u64, packets::Pos, packets::Pos)>,
                                            ProcessPacketError,
                                        >(None);
                                    };
                                    let (_, instance_guid, _) = character.index1();
                                    let pos = character.stats.pos;
                                    let rot = character.stats.rot;
                                    Ok(Some((instance_guid, pos, rot)))
                                },
                            })?;

                    if let Some((target_instance_guid, target_pos, target_rot)) = target_info {
                        let template_guid =
                            handlers::unique_guid::zone_template_guid(target_instance_guid);

                        broadcasts.append(&mut self.lock_enforcer().write_characters(
                            |characters_table_write_handle, minigame_data_lock_enforcer| {
                                let zones_lock_enforcer: ZoneLockEnforcer<'_> =
                                    minigame_data_lock_enforcer.into();
                                zones_lock_enforcer.write_zones(|zones_table_write_handle| {

                                    let zone_check = zones_table_write_handle
                                        .get(target_instance_guid)
                                        .map(|lock| {
                                            let zone = lock.read();
                                            (zone.house_data.is_some(), zone.is_minigame)
                                        });

                                    let Some((is_house, is_minigame)) = zone_check else {
                                        info!("[TELEPORT] Target zone {} not found", target_instance_guid);
                                        return Ok::<Vec<Broadcast>, ProcessPacketError>(Vec::new());
                                    };

                                    if is_minigame {
                                        info!(
                                            "[TELEPORT] Blocked: player {} tried to teleport to minigame zone {} (template {})",
                                            sender, target_instance_guid, template_guid
                                        );
                                        return Ok(Vec::new());
                                    }

                                    let (pos_override, rot_override) = if is_house {
                                        info!(
                                            "[TELEPORT] Teleporting player {} to player {}'s house zone {} (template {}) at default spawn",
                                            sender, target_guid, target_instance_guid, template_guid
                                        );
                                        (None, None)
                                    } else {
                                        info!(
                                            "[TELEPORT] Teleporting player {} to player {} at zone {} (template {}) pos=({:.1},{:.1},{:.1})",
                                            sender, target_guid, target_instance_guid, template_guid,
                                            target_pos.x, target_pos.y, target_pos.z
                                        );
                                        (Some(target_pos), Some(target_rot))
                                    };

                                    let Some(zone_handle) =
                                        zones_table_write_handle.get(target_instance_guid)
                                    else {
                                        return Ok(Vec::new());
                                    };

                                    crate::teleport_to_zone!(
                                        characters_table_write_handle,
                                        sender,
                                        zones_table_write_handle,
                                        &zone_handle.read(),
                                        pos_override,
                                        rot_override,
                                        self.mounts(),
                                        self,
                                    )
                                })
                            },
                        )?);
                    }
                }
                OpCode::PointOfInterestTeleportRequest => {
                    let teleport_request: PointOfInterestTeleportRequest =
                        DeserializePacket::deserialize(&mut cursor)?;

                    let Some((template_guid, point_of_interest)) = self
                        .points_of_interest()
                        .get(&teleport_request.point_of_interest_guid)
                    else {
                        return Err(ProcessPacketError::new(
                            ProcessPacketErrorType::ConstraintViolated,
                            format!(
                                "Player {} requested to teleport to unknown point of interest {}",
                                sender, teleport_request.point_of_interest_guid
                            ),
                        ));
                    };

                    if point_of_interest.teleport_enabled {
                        broadcasts.append(&mut teleport_anywhere(
                            point_of_interest.pos,
                            point_of_interest.rot,
                            DestinationZoneInstance::Any {
                                template_guid: *template_guid,
                            },
                            sender,
                        )?(self)?);
                    }
                }
                OpCode::TeleportToSafety => {
                    let mut packets = self.lock_enforcer().read_characters(|_| {
                        CharacterLockRequest {
                            read_guids: Vec::new(),
                            write_guids: Vec::new(),
                            character_consumer: |characters_table_read_handle, _, _, minigame_data_lock_enforcer| {
                                let Some((_, instance_guid, _)) = characters_table_read_handle.index1(player_guid(sender)) else {
                                    return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Unknown player {} tried to teleport to safety", sender)));
                                };

                                let zones_lock_enforcer: ZoneLockEnforcer = minigame_data_lock_enforcer.into();
                                zones_lock_enforcer.read_zones(|_| ZoneLockRequest {
                                    read_guids: vec![instance_guid],
                                    write_guids: Vec::new(),
                                    zone_consumer: |_, zones_read, _| {
                                        let Some(zone) = zones_read.get(&instance_guid) else {
                                            return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Player {} outside zone tried to teleport to safety", sender)));
                                        };

                                        let spawn_pos = zone.default_spawn_pos;
                                        let spawn_rot = zone.default_spawn_rot;

                                        Ok(teleport_within_zone(sender, spawn_pos, spawn_rot))
                                    },
                                })
                            },
                        }
                    })?;
                    broadcasts.append(&mut packets);
                }
                OpCode::Mount => {
                    broadcasts.append(&mut process_mount_packet(&mut cursor, sender, self)?);
                }
                OpCode::Pet => {
                    broadcasts.append(&mut process_pet_packet(&mut cursor, sender, self)?);
                }
                OpCode::Housing => {
                    broadcasts.append(&mut process_housing_packet(sender, self, &mut cursor)?);
                }
                OpCode::Chat => {
                    broadcasts.append(&mut process_chat_packet(&mut cursor, sender, self)?);
                }
                OpCode::Combat => {
                    broadcasts.append(&mut handlers::combat::process_combat_packet(
                        &mut cursor,
                        sender,
                        self,
                    )?);
                }
                OpCode::Ability => {
                    broadcasts.append(&mut handlers::combat::process_ability_packet(
                        &mut cursor,
                        sender,
                        self,
                    )?);
                }
                OpCode::Inventory => {
                    broadcasts.append(&mut process_inventory_packet(self, &mut cursor, sender)?);
                }
                OpCode::BrandishHolster => {
                    self.lock_enforcer().read_characters(|_| CharacterLockRequest {
                        read_guids: Vec::new(),
                        write_guids: vec![player_guid(sender)],
                        character_consumer: |characters_table_read_handle, _, mut characters_write, _| {
                            let Some(character_write_handle) = characters_write.get_mut(&player_guid(sender)) else {
                                return Err(ProcessPacketError::new(ProcessPacketErrorType::ConstraintViolated, format!("Unknown player {} requested to brandish or holster their weapon", sender)));
                            };

                            character_write_handle.brandish_or_holster();

                            let (_, instance_guid, chunk) = character_write_handle.index1();
                            let all_players_nearby = ZoneInstance::all_players_nearby(chunk, instance_guid, characters_table_read_handle);
                            broadcasts.push(Broadcast::Multi(all_players_nearby, vec![
                                GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: QueueAnimation {
                                        character_guid: player_guid(sender),
                                        animation_id: 3300,
                                        queue_pos: 0,
                                        delay_seconds: 0.0,
                                        duration_seconds: 2.0,
                                    }
                                }),
                                GamePacket::serialize(&TunneledPacket {
                                    unknown1: true,
                                    inner: UpdateWieldType {
                                        guid: player_guid(sender),
                                        wield_type: character_write_handle.stats.wield_type()
                                    }
                                }),
                            ]));
                            Ok(())
                        }
                    })?;
                }
                OpCode::Logout => {}
                OpCode::Minigame => {
                    broadcasts.append(&mut process_minigame_packet(&mut cursor, sender, self)?);
                }

                OpCode::Profile => {
                    broadcasts.append(&mut handlers::profile::process_profile_packet(
                        &mut cursor,
                        sender,
                        self,
                    )?);
                }
                OpCode::Portrait => {
                    broadcasts.append(&mut handlers::portrait::process_portrait_packet(
                        self,
                        &mut cursor,
                        sender,
                    )?);
                }
                OpCode::Store => {
                    broadcasts.append(&mut handlers::store::process_store_packet(
                        self,
                        &mut cursor,
                        sender,
                    )?);
                }
                OpCode::Purchase => {
                    broadcasts.append(&mut handlers::purchase::process_purchase_packet(
                        self,
                        &mut cursor,
                        sender,
                    )?);
                }
                OpCode::Friend => {
                    let request =
                        packets::friend_request::FriendRequestPacket::deserialize(&mut cursor)?;

                    let friend_request_result =
                        self.lock_enforcer()
                            .write_characters(|characters_table, _| {
                                use handlers::guid::GuidTableIndexer;

                                let sender_name = characters_table
                                    .get(player_guid(sender))
                                    .map(|c| {
                                        let character = c.read();
                                        character
                                            .stats
                                            .name
                                            .clone()
                                            .unwrap_or_else(|| format!("Player_{}", sender))
                                    })
                                    .unwrap_or_else(|| format!("Player_{}", sender));

                                let result = packets::friend_request::handle_friend_request(
                                    sender,
                                    &sender_name,
                                    &request,
                                );

                                let target_name = &request.target_name;
                                let target_guid =
                                    characters_table.keys_by_index2(target_name).next();

                                (sender_name, result, target_guid, target_name.clone())
                            });

                    let (sender_name, result, target_guid_option, target_name) =
                        friend_request_result;

                    match target_guid_option {
                        Some(target_guid) => {
                            let db_result = if let Some(repos) = self.player_repositories() {
                                match Ok::<&'static tokio::runtime::Runtime, std::io::Error>(
                                    &*crate::DB_RUNTIME,
                                ) {
                                    Ok(rt) => {
                                        let sender_guid_u64 = sender as u64;
                                        let target_guid_u64 = target_guid;
                                        let sender_name_clone = sender_name.clone();
                                        let target_name_clone = target_name.clone();

                                        rt.block_on(async {
                                            repos
                                                .friends
                                                .add_mutual_friendship(
                                                    sender_guid_u64,
                                                    &sender_name_clone,
                                                    target_guid_u64,
                                                    &target_name_clone,
                                                )
                                                .await
                                        })
                                    }
                                    Err(e) => {
                                        info!("Failed to create database runtime: {}", e);
                                        Err(crate::persistence::PersistenceError::api(format!(
                                            "Runtime error: {}",
                                            e
                                        )))
                                    }
                                }
                            } else {
                                Ok(crate::database::repositories::AddFriendResult::Success)
                            };

                            match db_result {
                                Ok(crate::database::repositories::AddFriendResult::Success) => {
                                    let mut response_buffer = Vec::new();
                                    use packet_serialize::SerializePacket;
                                    result.response.serialize(&mut response_buffer);
                                    broadcasts.push(Broadcast::Single(
                                        sender,
                                        vec![wrap_in_tunneled_client(&response_buffer)],
                                    ));

                                    let target_sender_id = shorten_player_guid(target_guid)?;

                                    let sender_friend_entry = packets::social_system::FriendEntry {
                                        friend_guid: target_guid as u32,
                                        friend_name: target_name.clone(),
                                        online_status: 1,
                                        location: "JediTemple".to_string(),
                                        world_id: 24,
                                        x_location: 0.0,
                                        z_location: 0.0,
                                    };
                                    let sender_friends_packet =
                                        packets::social_system::FriendsListPacket {
                                            owner_guid: sender,
                                            friends: vec![sender_friend_entry],
                                        };

                                    let sender_packets: Vec<Vec<u8>> = sender_friends_packet
                                        .get_separate_packets()
                                        .iter()
                                        .map(|p| wrap_in_tunneled_client(p))
                                        .collect();
                                    broadcasts.push(Broadcast::Single(sender, sender_packets));

                                    let target_friend_entry = packets::social_system::FriendEntry {
                                        friend_guid: sender,
                                        friend_name: sender_name.clone(),
                                        online_status: 1,
                                        location: "JediTemple".to_string(),
                                        world_id: 24,
                                        x_location: 0.0,
                                        z_location: 0.0,
                                    };
                                    let target_friends_packet =
                                        packets::social_system::FriendsListPacket {
                                            owner_guid: target_sender_id,
                                            friends: vec![target_friend_entry],
                                        };

                                    let target_packets: Vec<Vec<u8>> = target_friends_packet
                                        .get_separate_packets()
                                        .iter()
                                        .map(|p| wrap_in_tunneled_client(p))
                                        .collect();
                                    broadcasts
                                        .push(Broadcast::Single(target_sender_id, target_packets));
                                }
                                Ok(
                                    crate::database::repositories::AddFriendResult::AlreadyFriends,
                                ) => {
                                    let error_response = packets::friend_request::FriendRequestResponse {
                                        sub_opcode: 0x0b,
                                        status: 1,
                                        error_code: packets::friend_request::FriendRequestError::AlreadyFriends as u16,
                                    };
                                    let mut response_buffer = Vec::new();
                                    use packet_serialize::SerializePacket;
                                    error_response.serialize(&mut response_buffer);
                                    broadcasts.push(Broadcast::Single(
                                        sender,
                                        vec![wrap_in_tunneled_client(&response_buffer)],
                                    ));
                                }
                                Ok(
                                    crate::database::repositories::AddFriendResult::CannotAddSelf,
                                ) => {
                                    let error_response = packets::friend_request::FriendRequestResponse {
                                        sub_opcode: 0x0b,
                                        status: 1,
                                        error_code: packets::friend_request::FriendRequestError::CannotAddSelf as u16,
                                    };
                                    let mut response_buffer = Vec::new();
                                    use packet_serialize::SerializePacket;
                                    error_response.serialize(&mut response_buffer);
                                    broadcasts.push(Broadcast::Single(
                                        sender,
                                        vec![wrap_in_tunneled_client(&response_buffer)],
                                    ));
                                }
                                Ok(_) | Err(_) => {
                                    let error_response = packets::friend_request::FriendRequestResponse {
                                        sub_opcode: 0x0b,
                                        status: 1,
                                        error_code: packets::friend_request::FriendRequestError::DatabaseError as u16,
                                    };
                                    let mut response_buffer = Vec::new();
                                    use packet_serialize::SerializePacket;
                                    error_response.serialize(&mut response_buffer);
                                    broadcasts.push(Broadcast::Single(
                                        sender,
                                        vec![wrap_in_tunneled_client(&response_buffer)],
                                    ));
                                }
                            }

                        }
                        None => {
                            info!("  Target player '{}' not found online", target_name);

                            let error_response = packets::friend_request::FriendRequestResponse {
                                sub_opcode: 0x0b,
                                status: 1,
                                error_code:
                                    packets::friend_request::FriendRequestError::PlayerNotFound
                                        as u16,
                            };
                            let mut response_buffer = Vec::new();
                            use packet_serialize::SerializePacket;
                            error_response.serialize(&mut response_buffer);
                            broadcasts.push(Broadcast::Single(
                                sender,
                                vec![wrap_in_tunneled_client(&response_buffer)],
                            ));

                        }
                    }
                }

                OpCode::UiButtonClick => {
                    let packet = packets::ui_button::UiButtonClickPacket::deserialize(&mut cursor)?;

                    for interaction in &packet.interactions {
                        handlers::store::note_ui_button_for_set_selection(
                            sender,
                            &interaction.button_name,
                        );
                    }

                    let mut is_social_open = false;
                    for interaction in &packet.interactions {
                        if interaction.button_name.contains("showSocial") {
                            is_social_open = true;
                            break;
                        }
                    }

                    if is_social_open {
                        debug!(" SOCIAL WINDOW OPENING - Loading friends from database");

                        let player_name =
                            self.lock_enforcer()
                                .write_characters(|characters_table, _| {
                                    use handlers::guid::GuidTableIndexer;

                                    characters_table
                                        .get(player_guid(sender))
                                        .map(|c| {
                                            let character = c.read();
                                            character
                                                .stats
                                                .name
                                                .clone()
                                                .unwrap_or_else(|| format!("Player_{}", sender))
                                        })
                                        .unwrap_or_else(|| format!("Player_{}", sender))
                                });

                        let player_guid_val = sender as u64;
                        let mut response_packets: Vec<Vec<u8>> = Vec::new();

                        let state = packets::social_window::SocialWindowStatePacket::new(sender);
                        let mut state_buffer = Vec::new();
                        state.serialize(&mut state_buffer);
                        response_packets.push(state_buffer);

                        let identity = packets::social_system::PlayerSocialIdentityPacket {
                            player_guid: sender,
                            display_name: player_name.clone(),
                            social_id: sender as u64,
                            social_status: 1,
                        };
                        let mut identity_buffer = Vec::new();
                        identity.serialize(&mut identity_buffer);
                        response_packets.push(identity_buffer);

                        if let Some(player_repos) = self.player_repositories() {
                            if let Ok(rt) = Ok::<&'static tokio::runtime::Runtime, std::io::Error>(
                                &*crate::DB_RUNTIME,
                            ) {
                                if let Ok(db_friends) =
                                    rt.block_on(player_repos.friends.get_friends(player_guid_val))
                                {
                                    debug!(
                                        " Loaded {} friends for social window",
                                        db_friends.len()
                                    );

                                    let friend_entries: Vec<packets::social_system::FriendEntry> =
                                        db_friends
                                            .iter()
                                            .map(|f| {
                                                let (online_status, location, world_id): (
                                                    u8,
                                                    String,
                                                    u32,
                                                ) = if handlers::uchat_handler::ONLINE_PLAYERS
                                                    .is_online(f.friend_guid)
                                                {
                                                    if let Some((_, zone)) =
                                                        handlers::uchat_handler::ONLINE_PLAYERS
                                                            .get_player_info(f.friend_guid)
                                                    {
                                                        (1u8, zone, 24)
                                                    } else {
                                                        (1u8, "Online".to_string(), 24)
                                                    }
                                                } else {
                                                    (0u8, "Offline".to_string(), 0)
                                                };

                                                packets::social_system::FriendEntry {
                                                    friend_guid: f.friend_guid as u32,
                                                    friend_name: f.friend_name.clone(),
                                                    online_status,
                                                    location,
                                                    world_id,
                                                    x_location: 0.0,
                                                    z_location: 0.0,
                                                }
                                            })
                                            .collect();

                                    let friends_packet =
                                        packets::social_system::FriendsListPacket {
                                            owner_guid: sender,
                                            friends: friend_entries,
                                        };

                                    for pkt in friends_packet.get_separate_packets() {
                                        response_packets.push(wrap_in_tunneled_client(&pkt));
                                    }
                                }
                            }
                        }

                        broadcasts.push(Broadcast::Single(sender, response_packets));
                    } else {
                        if let Some(response_packets) =
                            packets::ui_button::handle_ui_button_click(sender, &packet)
                        {
                            broadcasts.push(Broadcast::Single(sender, response_packets));
                        }
                    }
                }

                OpCode::FriendSearch => {
                    let request =
                        packets::friend_search::FriendSearchPacket::deserialize(&mut cursor)?;
                    let response = packets::friend_search::handle_friend_search(sender, &request);

                    let mut response_buffer = Vec::new();
                    response.serialize(&mut response_buffer);
                    broadcasts.push(Broadcast::Single(sender, vec![response_buffer]));

                    if response
                        .results
                        .iter()
                        .any(|r| r.player_guid == sender && !r.can_add)
                    {
                        debug!(
                            " PHASE 4: Player searched for self - establishing profile context"
                        );

                        let context = packets::social_window::SocialProfileContextPacket {
                            player_guid: sender,
                            is_viewing_own_profile: true,
                            target_profile_guid: sender,
                            social_relationship: 0,
                        };
                        let mut context_buffer = Vec::new();
                        context.serialize(&mut context_buffer);
                        broadcasts.push(Broadcast::Single(sender, vec![context_buffer]));
                    }
                }
                OpCode::LobbyGameDefinition => {
                    debug!(" LobbyGameDefinition packet received!");
                    debug!("    Full hex: {:02X?}", &data);

                    if data.len() >= 6 {
                        let sub_cmd = u16::from_le_bytes([data[2], data[3]]);
                        let param = u16::from_le_bytes([data[4], data[5]]);
                        debug!("   Sub-command: 0x{:04X}, Param: 0x{:04X}", sub_cmd, param);
                    }
                }
                OpCode::UiInteractions => {
                    debug!(" UiInteractions packet received!");
                    debug!("    Hex: {:02X?}", &packet_preview);

                    if data.len() > 10 {
                        let sub_type = data[2];
                        if sub_type == 0x04 && data.len() > 7 {
                            let len1 =
                                u32::from_le_bytes([data[3], data[4], data[5], data[6]]) as usize;
                            if data.len() > 7 + len1 + 4 {
                                let name1 = String::from_utf8_lossy(&data[7..7 + len1]).to_string();

                                let offset2 = 7 + len1;
                                let len2 = u32::from_le_bytes([
                                    data[offset2],
                                    data[offset2 + 1],
                                    data[offset2 + 2],
                                    data[offset2 + 3],
                                ]) as usize;
                                if data.len() >= offset2 + 4 + len2 {
                                    let name2 = String::from_utf8_lossy(
                                        &data[offset2 + 4..offset2 + 4 + len2],
                                    )
                                    .to_string();

                                    debug!("    Widget: {}, Action: {}", name1, name2);

                                    let action_lc = name2.to_ascii_lowercase();
                                    let widget_lc = name1.to_ascii_lowercase();
                                    if action_lc.contains("buy")
                                        && (action_lc.contains("itemgroup")
                                            || widget_lc.contains("itemgroup"))
                                    {
                                        info!(
                                            " Set Buy-Now click detected (Widget={}, Action={}) - routing to set-buy",
                                            name1, name2
                                        );
                                        broadcasts.append(
                                            &mut handlers::store::process_set_buy_click(
                                                self, sender,
                                            )?,
                                        );
                                    }

                                    if name2.contains("Social")
                                        || name2.contains("Buddy")
                                        || name1.contains("Buddylist")
                                        || name1.contains("Social")
                                    {
                                        debug!(" SOCIAL/BUDDY INTERACTION DETECTED - Loading friends from database");

                                        let player_name = self.lock_enforcer().write_characters(
                                            |characters_table, _| {
                                                use handlers::guid::GuidTableIndexer;
                                                characters_table
                                                    .get(player_guid(sender))
                                                    .map(|c| {
                                                        let character = c.read();
                                                        character.stats.name.clone().unwrap_or_else(
                                                            || format!("Player_{}", sender),
                                                        )
                                                    })
                                                    .unwrap_or_else(|| format!("Player_{}", sender))
                                            },
                                        );

                                        let player_guid_val = sender as u64;
                                        let mut response_packets: Vec<Vec<u8>> = Vec::new();

                                        if let Some(player_repos) = self.player_repositories() {
                                            if let Ok(rt) = Ok::<
                                                &'static tokio::runtime::Runtime,
                                                std::io::Error,
                                            >(
                                                &*crate::DB_RUNTIME
                                            ) {
                                                if let Ok(db_friends) = rt.block_on(
                                                    player_repos
                                                        .friends
                                                        .get_friends(player_guid_val),
                                                ) {
                                                    debug!(" Loaded {} friends for social interaction", db_friends.len());

                                                    let friend_entries: Vec<packets::social_system::FriendEntry> = db_friends.iter().map(|f| {
                                                        let (online_status, location, world_id): (u8, String, u32) =
                                                            if handlers::uchat_handler::ONLINE_PLAYERS.is_online(f.friend_guid) {
                                                                if let Some((_, zone)) = handlers::uchat_handler::ONLINE_PLAYERS.get_player_info(f.friend_guid) {
                                                                    (1u8, zone, 24)
                                                                } else {
                                                                    (1u8, "Online".to_string(), 24)
                                                                }
                                                            } else {
                                                                (0u8, "Offline".to_string(), 0)
                                                            };

                                                        packets::social_system::FriendEntry {
                                                            friend_guid: f.friend_guid as u32,
                                                            friend_name: f.friend_name.clone(),
                                                            online_status,
                                                            location,
                                                            world_id,
                                                            x_location: 0.0,
                                                            z_location: 0.0,
                                                        }
                                                    }).collect();

                                                    let friends_packet =
                                                        packets::social_system::FriendsListPacket {
                                                            owner_guid: sender,
                                                            friends: friend_entries,
                                                        };

                                                    for pkt in friends_packet.get_separate_packets()
                                                    {
                                                        response_packets
                                                            .push(wrap_in_tunneled_client(&pkt));
                                                    }

                                                    debug!(" Sent {} friends list packets (TunneledClient)", response_packets.len());
                                                }
                                            }
                                        }

                                        if !response_packets.is_empty() {
                                            broadcasts
                                                .push(Broadcast::Single(sender, response_packets));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                OpCode::ClientMetrics => {}
                OpCode::ClientLog => {}
                _ => {
                    return Err(ProcessPacketError::new(
                        ProcessPacketErrorType::UnknownOpCode,
                        format!("Unimplemented: {:?}, {:x?}", op_code, data),
                    ))
                }
            },
            Err(_) => {
                let _session_time = std::time::Instant::now();

                debug!(" UNKNOWN PACKET ANALYSIS:");
                debug!("   - OpCode: 0x{:02x} ({})", raw_op_code, raw_op_code);
                debug!("   - Size: {} bytes", data.len());
                debug!("   - Sender: {}", sender);
                debug!("   - Hex: {:02x?}", data);

                if data.len() >= 4 {
                    let possible_guid = u32::from_le_bytes([data[2], data[3], data[4], data[5]]);
                    if possible_guid == sender {
                        debug!("     POTENTIAL PROFILE PACKET - contains sender GUID!");
                    }
                }

                match raw_op_code {
                    88 => {
                        debug!("    OpCode 88 (0x58) - First unknown after login");
                        debug!("   - Hypothesis: Profile state establishment");

                        if data.len() >= 8 {
                            let sub_op = u16::from_le_bytes([data[2], data[3]]);
                            let value = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
                            debug!("   - Sub OpCode: 0x{:02x}", sub_op);
                            debug!("   - Value: {}", value);
                        }

                        return Ok(Vec::new());
                    }
                    168 => {
                        debug!("    OpCode 168 (0xa8) - Second unknown after login");
                        debug!("   - Hypothesis: UI state initialization");

                        if data.len() >= 6 {
                            let value = u32::from_le_bytes([data[2], data[3], data[4], data[5]]);
                            debug!("   - Value: 0x{:08x}", value);
                        }

                        return Ok(Vec::new());
                    }
                    140 => {
                        debug!("    OpCode 140 (0x8c) - UI button click");
                        debug!("   - Hypothesis: Related to profile window interactions");

                        if data.len() >= 10 {
                            let interaction_type =
                                u32::from_le_bytes([data[2], data[3], data[4], data[5]]);
                            debug!("   - Interaction Type: {}", interaction_type);

                            if let Ok(s) = String::from_utf8(data[10..].to_vec()) {
                                debug!("   - Button/Element: {}", s);
                            }
                        }

                        return Ok(Vec::new());
                    }
                    _ => {
                        debug!("   - Unknown OpCode - not one we're tracking");
                    }
                }

                return Err(ProcessPacketError::new(
                    ProcessPacketErrorType::UnknownOpCode,
                    format!("Unknown op code: {}, {:x?}", raw_op_code, data),
                ));
            }
        }

        Ok(broadcasts)
    }

    pub fn costs(&self) -> &BTreeMap<u32, CostEntry> {
        &self.costs
    }

    pub fn customizations(&self) -> &BTreeMap<u32, Customization> {
        &self.customizations
    }

    pub fn customization_item_mappings(&self) -> &BTreeMap<u32, Vec<u32>> {
        &self.customization_item_mappings
    }

    pub fn default_sabers(&self) -> &BTreeMap<u32, DefaultSaber> {
        &self.default_sabers
    }

    pub fn items(&self) -> &BTreeMap<u32, ItemDefinition> {
        &self.items
    }

    pub fn item_classes(&self) -> &ItemClassDefinitions {
        &self.item_classes
    }

    pub fn read_zone_templates(&self) -> &BTreeMap<u8, ZoneTemplate> {
        &self.zone_templates
    }

    pub fn minigames(&self) -> &AllMinigameConfigs {
        &self.minigames
    }

    pub fn mounts(&self) -> &BTreeMap<u32, MountConfig> {
        &self.mounts
    }

    pub fn points_of_interest(&self) -> &BTreeMap<u32, (u8, PointOfInterestConfig)> {
        &self.points_of_interest
    }

    pub fn start_time(&self) -> Instant {
        self.start_time
    }

    pub fn lock_enforcer(&self) -> CharacterLockEnforcer {
        self.lock_enforcer_source.lock_enforcer()
    }

    pub fn profile_config(&self) -> &profile_config::ProfileConfig {
        &self.profile_config
    }

    pub fn session_validator(&self) -> &SessionValidator {
        &self.session_validator
    }

    pub fn marketplace_listings(&self) -> &[MarketplaceListing] {
        &self.marketplace_listings
    }

    pub fn marketplace_store_categories(&self) -> &[MarketplaceCategoryRow] {
        &self.marketplace_store_categories
    }

    pub fn marketplace_store_category_groups(&self) -> &[MarketplaceCategoryGroupRow] {
        &self.marketplace_store_category_groups
    }

    pub fn marketplace_item_groups_db(&self) -> &[MarketplaceItemGroupRow] {
        &self.marketplace_item_groups_db
    }

    pub fn item_group_row_by_guid(&self, group_guid: u32) -> Option<MarketplaceItemGroupRow> {
        self.item_groups
            .definitions
            .iter()
            .find(|d| d.guid as u32 == group_guid)
            .map(|d| MarketplaceItemGroupRow {
                group_guid: d.guid,
                name_id: d.name_id,
                description_id: d.description_id,
                icon_set_id: d.icon_set_id,
                sort_order: d.sort_order as i32,
                category: d.category,
                page: d.page,
                unknown2: d.unknown2,
                unknown9: d.unknown9,
                unknown10: d.unknown10,
                unknown11: d.unknown11,
                unknown12: d.unknown12,
                unknown13: d.unknown13,
                unknown14: d.unknown14,
                unknown16: d.unknown16.clone(),
                unknown17: d.unknown17,
                members: d
                    .items
                    .iter()
                    .map(|it| MarketplaceItemGroupMemberRow {
                        item_guid: it.guid,
                        quantity: it.unknown.max(1),
                        sort_order: 0,
                    })
                    .collect(),
            })
    }

    pub fn marketplace_billboards(&self) -> &[MarketplaceBillboardRow] {
        &self.marketplace_billboards
    }

    pub fn pets(&self) -> &BTreeMap<u32, PetConfigRow> {
        &self.pets
    }

    pub fn house_fixtures(&self) -> &BTreeMap<u32, HouseFixtureRow> {
        &self.house_fixtures
    }

    pub fn get_or_create_instance(
        &self,
        characters: &mut CharacterTableWriteHandle<'_>,
        zones: &mut ZoneTableWriteHandle<'_>,
        template_guid: u8,
        required_capacity: u32,
    ) -> Result<u64, ProcessPacketError> {
        let instances = GameServer::unfilled_zones_by_template(
            characters,
            zones,
            template_guid,
            required_capacity,
        );
        if !instances.is_empty() {
            let index = rand::thread_rng().gen_range(0..instances.len());
            return Ok(instances[index]);
        }

        let Some(new_instance_index) = GameServer::find_min_unused_zone_index(zones, template_guid)
        else {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!("At capacity for zones for template ID {}", template_guid),
            ));
        };

        let Some(template) = self.zone_templates.get(&template_guid) else {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!(
                    "Tried to teleport to unknown zone template {}",
                    template_guid
                ),
            ));
        };

        if required_capacity > template.max_players {
            return Err(ProcessPacketError::new(
                ProcessPacketErrorType::ConstraintViolated,
                format!(
                    "Zone template {} (capacity {}) does not have the required capacity {}",
                    template_guid, template.max_players, required_capacity
                ),
            ));
        }

        let instance_guid = zone_instance_guid(new_instance_index, template_guid);
        let new_instance = template.to_zone_instance(instance_guid, None, characters);
        zones.insert(new_instance);
        Ok(instance_guid)
    }

    fn unfilled_zones_by_template(
        characters: &CharacterTableWriteHandle<'_>,
        zones: &ZoneTableWriteHandle<'_>,
        template_guid: u8,
        required_capacity: u32,
    ) -> Vec<u64> {
        let unfilled_zones = zones
            .values_by_index1(template_guid)
            .filter_map(|zone_lock| {
                let zone_read_handle = zone_lock.read();
                let instance_guid = zone_read_handle.guid();

                let range = (
                    CharacterCategory::PlayerReady,
                    instance_guid,
                    Character::MIN_CHUNK,
                )
                    ..=(
                        CharacterCategory::PlayerUnready,
                        instance_guid,
                        Character::MAX_CHUNK,
                    );
                let current_players = characters.keys_by_index1_range(range).count() as u32;

                let remaining_capacity =
                    zone_read_handle.max_players.saturating_sub(current_players);

                if required_capacity <= remaining_capacity {
                    Some(instance_guid)
                } else {
                    None
                }
            })
            .collect();

        unfilled_zones
    }

    fn find_min_unused_zone_index(
        zones: &ZoneTableWriteHandle<'_>,
        template_guid: u8,
    ) -> Option<u32> {
        let used_indices: BTreeSet<u32> = zones
            .keys_by_index1(template_guid)
            .map(shorten_zone_index)
            .collect();
        let Some(max) = used_indices.last() else {
            return Some(0);
        };

        if *max == u32::MAX {
            used_indices
                .iter()
                .find(|index| !used_indices.contains(&(*index).saturating_sub(1)))
                .map(|used_index| *used_index - 1)
        } else {
            Some(max + 1)
        }
    }
}
