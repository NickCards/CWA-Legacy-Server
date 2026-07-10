use serde::Deserialize;

use crate::game_server::handlers::mount::MountConfig;
use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
struct MountDto {
    id: u32,
    speed_multiplier: f32,
    jump_height_multiplier: f32,
    gravity_multiplier: f32,
    model_id: u32,
    texture: String,
    name_id: u32,
    icon_set_id: u32,
    mount_composite_effect: u32,
    dismount_composite_effect: u32,
}

fn dto_to_mount(dto: MountDto) -> MountConfig {
    MountConfig {
        comment: serde::de::IgnoredAny,
        id: dto.id,
        speed_multiplier: dto.speed_multiplier,
        jump_height_multiplier: dto.jump_height_multiplier,
        gravity_multiplier: dto.gravity_multiplier,
        model_id: dto.model_id,
        texture: dto.texture,
        name_id: dto.name_id,
        icon_set_id: dto.icon_set_id,
        mount_composite_effect: dto.mount_composite_effect,
        dismount_composite_effect: dto.dismount_composite_effect,
    }
}

pub struct MountsRepository {
    api: ApiClient,
}

impl MountsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<MountConfig>, PersistenceError> {
        let dtos: Vec<MountDto> = self
            .api
            .get_opt("/v1/catalog/mounts")
            .await?
            .unwrap_or_default();
        Ok(dtos.into_iter().map(dto_to_mount).collect())
    }

    pub async fn fetch_by_guid(&self, guid: u32) -> Result<Option<MountConfig>, PersistenceError> {
        let dto: Option<MountDto> = self
            .api
            .get_opt(&format!("/v1/catalog/mounts/{}", guid))
            .await?;
        Ok(dto.map(dto_to_mount))
    }
}
