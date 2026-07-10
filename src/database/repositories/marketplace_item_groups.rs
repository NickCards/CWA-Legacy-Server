use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct MarketplaceItemGroupMemberRow {
    pub item_guid: u32,
    pub quantity: u32,
    pub sort_order: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MarketplaceItemGroupRow {
    pub group_guid: i32,
    pub name_id: u32,
    pub description_id: u32,
    pub icon_set_id: u32,
    pub sort_order: i32,

    pub category: u32,
    pub page: u32,
    pub unknown2: i32,
    pub unknown9: u32,
    pub unknown10: u32,
    pub unknown11: bool,
    pub unknown12: u32,
    pub unknown13: u32,
    pub unknown14: u32,
    pub unknown16: String,
    pub unknown17: bool,
    pub members: Vec<MarketplaceItemGroupMemberRow>,
}

pub struct MarketplaceItemGroupsRepository {
    api: ApiClient,
}

impl MarketplaceItemGroupsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<MarketplaceItemGroupRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/marketplace/item-groups")
            .await?
            .unwrap_or_default())
    }
}
