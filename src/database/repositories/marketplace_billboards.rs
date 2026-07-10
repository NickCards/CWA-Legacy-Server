use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct MarketplaceBillboardPanelRow {
    pub panel_id: i32,
    pub sort_order: i32,
    pub members_only: bool,
    pub swf_name: String,
    pub unknown1: u32,
    pub unknown2: u32,
    pub unknown3: u32,
    pub unknown4: u32,
    pub unknown5: u32,
    pub unknown6: u32,
    pub unknown7: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MarketplaceBillboardRow {
    pub billboard_id: i32,
    pub sort_order: i32,
    pub is_visible: bool,
    pub unknown1: u32,
    pub unknown2: u32,
    pub panels: Vec<MarketplaceBillboardPanelRow>,
}

pub struct MarketplaceBillboardsRepository {
    api: ApiClient,
}

impl MarketplaceBillboardsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all_active(&self) -> Result<Vec<MarketplaceBillboardRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/marketplace/billboards")
            .await?
            .unwrap_or_default())
    }
}
