use serde::{Deserialize, Serialize};

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerLocationData {
    pub player_guid: u64,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub pos_w: f32,
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub rot_w: f32,
    pub current_zone: Option<i32>,
    pub instance_guid: Option<u64>,
}

pub struct PlayerLocationRepository {
    api: ApiClient,
}

impl PlayerLocationRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    fn base(player_guid: u64) -> String {
        format!("/v1/players/{}/location", player_guid)
    }

    pub async fn create(&self, location_data: &PlayerLocationData) -> Result<(), PersistenceError> {
        self.api
            .post_json(&Self::base(location_data.player_guid), location_data)
            .await
    }

    pub async fn get_by_player_guid(
        &self,
        player_guid: u64,
    ) -> Result<Option<PlayerLocationData>, PersistenceError> {
        self.api.get_opt(&Self::base(player_guid)).await
    }

    pub async fn update(&self, location_data: &PlayerLocationData) -> Result<(), PersistenceError> {
        self.api
            .put_json(&Self::base(location_data.player_guid), location_data)
            .await
    }

    pub async fn delete(&self, player_guid: u64) -> Result<(), PersistenceError> {
        self.api.delete(&Self::base(player_guid)).await
    }

    pub async fn update_position(
        &self,
        player_guid: u64,
        pos_x: f32,
        pos_y: f32,
        pos_z: f32,
        pos_w: f32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/position", Self::base(player_guid)),
                &serde_json::json!({
                    "pos_x": pos_x, "pos_y": pos_y, "pos_z": pos_z, "pos_w": pos_w,
                }),
            )
            .await
    }

    pub async fn update_rotation(
        &self,
        player_guid: u64,
        rot_x: f32,
        rot_y: f32,
        rot_z: f32,
        rot_w: f32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/rotation", Self::base(player_guid)),
                &serde_json::json!({
                    "rot_x": rot_x, "rot_y": rot_y, "rot_z": rot_z, "rot_w": rot_w,
                }),
            )
            .await
    }

    pub async fn update_zone(
        &self,
        player_guid: u64,
        current_zone: Option<i32>,
        instance_guid: Option<u64>,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/zone", Self::base(player_guid)),
                &serde_json::json!({
                    "current_zone": current_zone,
                    "instance_guid": instance_guid,
                }),
            )
            .await
    }
}
