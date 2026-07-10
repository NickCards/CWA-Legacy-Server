use serde::Deserialize;

use crate::game_server::packets::item::WieldType;
use crate::game_server::packets::reference_data::ItemClassDefinition;
use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
struct ItemClassDto {
    guid: i32,
    name_id: u32,
    icon_set_id: u32,
    wield_type: Option<String>,
    stat_id: u32,
    battle_class_name_id: u32,
}

fn map_wield_type_from_database(wield_type_str: Option<String>) -> WieldType {
    match wield_type_str.as_deref() {
        Some("None") => WieldType::None,
        Some("SingleSaber") => WieldType::SingleSaber,
        Some("StaffSaber") => WieldType::StaffSaber,
        Some("ReverseSingleSaber") => WieldType::ReverseSingleSaber,
        Some("DualSaber") => WieldType::DualSaber,
        Some("SinglePistol") => WieldType::SinglePistol,
        Some("Rifle") => WieldType::Rifle,
        Some("SniperRifle") => WieldType::SniperRifle,
        Some("RocketLauncher") => WieldType::RocketLauncher,
        Some("FlameThrower") => WieldType::FlameThrower,
        Some("DualPistol") => WieldType::DualPistol,
        Some("Staff") => WieldType::Staff,
        Some("Misc") => WieldType::Misc,
        Some("Bow") => WieldType::Bow,
        Some("Sparklers") => WieldType::Sparklers,
        Some("HeavyCannon") => WieldType::HeavyCannon,
        _ => {
            crate::debug!(
                "Unknown wield_type in database: {:?}, defaulting to None",
                wield_type_str
            );
            WieldType::None
        }
    }
}

fn dto_to_item_class(dto: ItemClassDto) -> ItemClassDefinition {
    ItemClassDefinition {
        comment: serde::de::IgnoredAny,
        guid: dto.guid,
        name_id: dto.name_id,
        icon_set_id: dto.icon_set_id,
        wield_type: map_wield_type_from_database(dto.wield_type),
        stat_id: dto.stat_id,
        battle_class_name_id: dto.battle_class_name_id,
    }
}

pub struct ItemClassesRepository {
    api: ApiClient,
}

impl ItemClassesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<ItemClassDefinition>, PersistenceError> {
        let dtos: Vec<ItemClassDto> = self
            .api
            .get_opt("/v1/catalog/item-classes")
            .await?
            .unwrap_or_default();
        Ok(dtos.into_iter().map(dto_to_item_class).collect())
    }

    pub async fn fetch_by_guid(
        &self,
        guid: i32,
    ) -> Result<Option<ItemClassDefinition>, PersistenceError> {
        let dto: Option<ItemClassDto> = self
            .api
            .get_opt(&format!("/v1/catalog/item-classes/{}", guid))
            .await?;
        Ok(dto.map(dto_to_item_class))
    }
}
