use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct PetConfigRow {
    pub guid: u32,
    pub name_id: u32,
    pub icon_set_id: u32,
    pub pet_model_id: u32,
    pub texture_alias: String,
    pub description_id: u32,

    pub display_name: String,
}

pub struct PetsRepository {
    api: ApiClient,
}

impl PetsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<PetConfigRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt("/v1/catalog/pets")
            .await?
            .unwrap_or_default())
    }

    pub async fn fetch_by_guid(&self, guid: u32) -> Result<Option<PetConfigRow>, PersistenceError> {
        self.api
            .get_opt(&format!("/v1/catalog/pets/{}", guid))
            .await
    }
}
