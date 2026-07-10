use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct PlayerHouseRow {
    pub id: i32,
    pub player_guid: u64,
    pub zone_template_guid: i32,
    pub custom_name: Option<String>,
    pub is_locked: bool,
    pub is_published: bool,
    pub is_rateable: bool,
    pub rating: f32,
    pub total_votes: i32,
    pub furniture_score: i32,
}

#[derive(Debug, Deserialize)]
struct CreatedResult {
    created: bool,
}

pub struct PlayerHousesRepository {
    api: ApiClient,
}

impl PlayerHousesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn get_by_player_guid(
        &self,
        player_guid: u64,
    ) -> Result<Vec<PlayerHouseRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/houses", player_guid))
            .await?
            .unwrap_or_default())
    }

    pub async fn get(
        &self,
        player_guid: u64,
        zone_template_guid: i32,
    ) -> Result<Option<PlayerHouseRow>, PersistenceError> {
        self.api
            .get_opt(&format!(
                "/v1/players/{}/houses/{}",
                player_guid, zone_template_guid
            ))
            .await
    }

    pub async fn get_by_template_owner(
        &self,
        owner_player_guid: u64,
        zone_template_guid: i32,
    ) -> Result<Option<PlayerHouseRow>, PersistenceError> {
        self.get(owner_player_guid, zone_template_guid).await
    }

    pub async fn create_if_absent(
        &self,
        player_guid: u64,
        zone_template_guid: i32,
        custom_name: Option<&str>,
    ) -> Result<bool, PersistenceError> {
        let res: CreatedResult = self
            .api
            .post_recv(
                &format!(
                    "/v1/players/{}/houses/{}/create-if-absent",
                    player_guid, zone_template_guid
                ),
                &serde_json::json!({ "custom_name": custom_name }),
            )
            .await?;
        Ok(res.created)
    }

    pub async fn update_name(
        &self,
        player_guid: u64,
        zone_template_guid: i32,
        custom_name: &str,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!(
                    "/v1/players/{}/houses/{}/name",
                    player_guid, zone_template_guid
                ),
                &serde_json::json!({ "custom_name": custom_name }),
            )
            .await
    }

    pub async fn set_locked(
        &self,
        player_guid: u64,
        zone_template_guid: i32,
        is_locked: bool,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!(
                    "/v1/players/{}/houses/{}/locked",
                    player_guid, zone_template_guid
                ),
                &serde_json::json!({ "is_locked": is_locked }),
            )
            .await
    }

    pub async fn get_all(&self) -> Result<Vec<PlayerHouseRow>, PersistenceError> {
        Ok(self.api.get_opt("/v1/houses").await?.unwrap_or_default())
    }

    pub async fn set_published(
        &self,
        player_guid: u64,
        zone_template_guid: i32,
        is_published: bool,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!(
                    "/v1/players/{}/houses/{}/published",
                    player_guid, zone_template_guid
                ),
                &serde_json::json!({ "is_published": is_published }),
            )
            .await
    }
}
