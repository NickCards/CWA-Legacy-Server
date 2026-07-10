use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct HouseFixtureRow {
    pub guid: u32,
    pub name_id: u32,
    pub icon_set_id: u32,
    pub description_id: u32,
    pub model_name: String,
    pub texture_alias: String,
    pub item_guid: Option<u32>,
}

pub struct HouseFixturesRepository {
    api: ApiClient,
}

impl HouseFixturesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<HouseFixtureRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/catalog/house-fixtures")
            .await?
            .unwrap_or_default())
    }

    pub async fn fetch_by_guid(
        &self,
        guid: u32,
    ) -> Result<Option<HouseFixtureRow>, PersistenceError> {
        self.api
            .get_opt(&format!("/v1/catalog/house-fixtures/{}", guid))
            .await
    }
}
