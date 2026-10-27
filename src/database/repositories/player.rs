use serde::{Deserialize, Serialize};

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Deserialize)]
pub struct WorldRewardReceipt {
    pub credits: i32,
    pub awarded_credits: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerData {
    pub guid: u64,
    pub account_guid: u64,
    pub first_name: String,
    pub last_name: String,
    pub gender: i32,
    pub credits: i32,
    pub station_cash: i32,
    pub account_creation_date: u64,
    pub account_age: i32,
    pub account_play_time: i32,
    pub membership_status1: bool,
    pub membership_status2: bool,
    pub membership_status3: bool,
    pub membership_status4: bool,
    pub active_battle_class: i32,
    pub equipped_title: i32,
    pub unknown9: i32,
    pub unknown10: i32,
    pub unknown11: i32,
    pub unknown12: i32,
    pub unknown13: i32,
    pub unknown14: bool,
    pub unknown15: i32,
    pub unknown16: i32,
    pub unknown17: bool,
    pub pet_unknown1: i32,
    pub pet_unknown2: u64,
    pub vehicle_unknown1: i32,
}

pub struct PlayerRepository {
    api: ApiClient,
}

impl PlayerRepository {
    pub async fn claim_world_reward(&self, player_guid: u64, claim_id: uuid::Uuid, credits: u32)
        -> Result<WorldRewardReceipt, PersistenceError> {
        self.api.post_recv(&format!("/v1/players/{player_guid}/world-rewards"),
            &serde_json::json!({"claim_id":claim_id,"credits":credits})).await
    }
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn create(&self, player_data: &PlayerData) -> Result<(), PersistenceError> {
        self.api.post_json("/v1/players", player_data).await
    }

    pub async fn get_by_guid(
        &self,
        player_guid: u64,
    ) -> Result<Option<PlayerData>, PersistenceError> {
        self.api
            .get_opt(&format!("/v1/players/{}", player_guid))
            .await
    }

    pub async fn update(&self, player_data: &PlayerData) -> Result<(), PersistenceError> {
        self.api
            .put_json(&format!("/v1/players/{}", player_data.guid), player_data)
            .await
    }

    pub async fn update_credits(
        &self,
        player_guid: u64,
        credits: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("/v1/players/{}/credits", player_guid),
                &serde_json::json!({ "credits": credits }),
            )
            .await
    }

    pub async fn update_active_battle_class(
        &self,
        player_guid: u64,
        active_battle_class: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("/v1/players/{}/active-battle-class", player_guid),
                &serde_json::json!({ "active_battle_class": active_battle_class }),
            )
            .await
    }

    pub async fn delete(&self, player_guid: u64) -> Result<(), PersistenceError> {
        self.api
            .delete(&format!("/v1/players/{}", player_guid))
            .await
    }

    pub async fn get_by_name(
        &self,
        first_name: &str,
        last_name: &str,
    ) -> Result<Option<PlayerData>, PersistenceError> {
        self.api
            .get_opt_query(
                "/v1/player-by-name",
                &[
                    ("first_name", first_name.to_string()),
                    ("last_name", last_name.to_string()),
                ],
            )
            .await
    }
}
