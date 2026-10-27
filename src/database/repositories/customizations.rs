use serde::Deserialize;

use crate::game_server::packets::player_update::Customization;
use crate::game_server::packets::player_update::CustomizationSlot;
use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
struct CustomizationDto {
    guid: u32,
    customization_slot: String,
    customization_param1: String,
    customization_param2: u32,
}

fn parse_customization_slot(slot_str: &str) -> CustomizationSlot {
    match slot_str.trim() {
        "HeadModel" => CustomizationSlot::HeadModel,
        "SkinTone" => CustomizationSlot::SkinTone,
        "HairStyle" => CustomizationSlot::HairStyle,
        "HairColor" => CustomizationSlot::HairColor,
        "EyeColor" => CustomizationSlot::EyeColor,
        "FacialHair" => CustomizationSlot::FacialHair,
        "FacePattern" => CustomizationSlot::FacePattern,
        "BodyModel" => CustomizationSlot::BodyModel,
        _ => {
            crate::debug!(
                "[CUSTOMIZATION]  Unknown customization_slot: '{}'",
                slot_str
            );
            CustomizationSlot::None
        }
    }
}

fn dto_to_customization(dto: CustomizationDto) -> Customization {
    Customization {
        comment: serde::de::IgnoredAny,
        customization_slot: parse_customization_slot(&dto.customization_slot),
        customization_param1: dto.customization_param1,
        customization_param2: dto.customization_param2,
        guid: dto.guid,
    }
}

pub struct CustomizationsRepository {
    api: ApiClient,
}

impl CustomizationsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<Customization>, PersistenceError> {
        let dtos: Vec<CustomizationDto> = self
            .api
            .get_opt("/v1/catalog/customizations")
            .await?
            .unwrap_or_default();
        Ok(dtos.into_iter().map(dto_to_customization).collect())
    }

    pub async fn fetch_by_guid(
        &self,
        guid: u32,
    ) -> Result<Option<Customization>, PersistenceError> {
        let dto: Option<CustomizationDto> = self
            .api
            .get_opt(&format!("/v1/catalog/customizations/{}", guid))
            .await?;
        Ok(dto.map(dto_to_customization))
    }

    pub async fn fetch_all_mappings(&self) -> Result<Vec<(u32, u32)>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/catalog/customization-mappings")
            .await?
            .unwrap_or_default())
    }
}
