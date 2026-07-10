use serde::{Deserialize, Serialize};

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerSocialProfileData {
    pub player_guid: u64,
    pub selected_hero_id: Option<u32>,
    pub selected_quote_id: Option<u32>,
    pub selected_hobby_id: Option<u32>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub struct PlayerSocialProfileRepository {
    api: ApiClient,
}

impl PlayerSocialProfileRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn get_by_player_guid(
        &self,
        player_guid: u64,
    ) -> Result<Option<PlayerSocialProfileData>, PersistenceError> {
        self.api
            .get_opt(&format!("/v1/players/{}/social-profile", player_guid))
            .await
    }

    pub async fn upsert_selections(
        &self,
        player_guid: u64,
        selected_hero_id: Option<u32>,
        selected_quote_id: Option<u32>,
        selected_hobby_id: Option<u32>,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("/v1/players/{}/social-profile", player_guid),
                &serde_json::json!({
                    "selected_hero_id": selected_hero_id,
                    "selected_quote_id": selected_quote_id,
                    "selected_hobby_id": selected_hobby_id,
                }),
            )
            .await
    }
}
