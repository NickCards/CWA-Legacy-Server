use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct MarketplaceCategoryRow {
    pub category_guid: i32,
    pub name_id: u32,
    pub icon_set_id: u32,
    pub sort_order: i32,
    pub visible: bool,
    pub unknown1: u32,
    pub unknown2: u32,
    pub unknown3: u32,
    pub unknown4: u32,
    pub unknown5: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MarketplaceCategoryGroupRow {
    pub group_guid: i32,
    pub parent_category_guid: i32,
    pub name_id: u32,
    pub sort_order: i32,
    pub unknown1: u32,
    pub member_guids: Vec<u32>,
}

pub struct MarketplaceCategoriesRepository {
    api: ApiClient,
}

impl MarketplaceCategoriesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all_categories(
        &self,
    ) -> Result<Vec<MarketplaceCategoryRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/marketplace/categories")
            .await?
            .unwrap_or_default())
    }

    pub async fn fetch_all_groups(
        &self,
    ) -> Result<Vec<MarketplaceCategoryGroupRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/marketplace/category-groups")
            .await?
            .unwrap_or_default())
    }
}
