use serde::Deserialize;

use crate::game_server::packets::reference_data::CategoryDefinition;
use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
struct CategoryDto {
    guid: i32,
    name_id: u32,
    icon_set_id: u32,
    sort_order: i32,
    visible: bool,
}

fn dto_to_category(dto: CategoryDto) -> CategoryDefinition {
    CategoryDefinition {
        comment: serde::de::IgnoredAny,
        guid: dto.guid,
        name_id: dto.name_id,
        icon_set_id: dto.icon_set_id,
        sort_order: dto.sort_order,
        visible: dto.visible,
    }
}

pub struct ItemCategoriesRepository {
    api: ApiClient,
}

impl ItemCategoriesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<CategoryDefinition>, PersistenceError> {
        let dtos: Vec<CategoryDto> = self
            .api
            .get_opt("/v1/catalog/item-categories")
            .await?
            .unwrap_or_default();
        Ok(dtos.into_iter().map(dto_to_category).collect())
    }

    pub async fn fetch_by_guid(
        &self,
        guid: i32,
    ) -> Result<Option<CategoryDefinition>, PersistenceError> {
        let dto: Option<CategoryDto> = self
            .api
            .get_opt(&format!("/v1/catalog/item-categories/{}", guid))
            .await?;
        Ok(dto.map(dto_to_category))
    }

    pub async fn fetch_all_relations(&self) -> Result<Vec<(u32, u32)>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/catalog/item-category-relations")
            .await?
            .unwrap_or_default())
    }
}
