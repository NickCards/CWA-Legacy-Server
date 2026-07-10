use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct PlayerHouseFixtureData {
    pub id: i32,
    pub player_guid: u64,
    pub fixture_guid: u32,
    pub instance_guid: u64,
    pub quantity: i32,
    pub is_placed: bool,
    pub pos_x: Option<f32>,
    pub pos_y: Option<f32>,
    pub pos_z: Option<f32>,

    pub rot: Option<f32>,
    pub rot_x: Option<f32>,
    pub rot_z: Option<f32>,
    pub rot_w: Option<f32>,
    pub scale: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct IdResult {
    id: i32,
}

pub struct PlayerHouseFixturesRepository {
    api: ApiClient,
}

impl PlayerHouseFixturesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub fn api(&self) -> &ApiClient {
        &self.api
    }

    pub async fn get_by_player_guid(
        &self,
        player_guid: u64,
    ) -> Result<Vec<PlayerHouseFixtureData>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/house-fixtures", player_guid))
            .await?
            .unwrap_or_default())
    }

    pub async fn add_fixture(
        &self,
        player_guid: u64,
        fixture_guid: u32,
        instance_guid: u64,
        quantity: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(
                &format!("/v1/players/{}/house-fixtures", player_guid),
                &serde_json::json!({
                    "fixture_guid": fixture_guid,
                    "instance_guid": instance_guid,
                    "quantity": quantity,
                }),
            )
            .await
    }

    pub async fn get_placed_by_instance(
        &self,
        instance_guid: u64,
    ) -> Result<Vec<PlayerHouseFixtureData>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/house-instances/{}/fixtures", instance_guid))
            .await?
            .unwrap_or_default())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_placed_fixture(
        &self,
        player_guid: u64,
        fixture_guid: u32,
        instance_guid: u64,
        pos_x: f32,
        pos_y: f32,
        pos_z: f32,
        rot_x: f32,
        rot_y: f32,
        rot_z: f32,
        rot_w: f32,
        scale: f32,
    ) -> Result<i32, PersistenceError> {
        let res: IdResult = self
            .api
            .post_recv(
                &format!("/v1/players/{}/house-fixtures/placed", player_guid),
                &serde_json::json!({
                    "fixture_guid": fixture_guid,
                    "instance_guid": instance_guid,
                    "pos_x": pos_x, "pos_y": pos_y, "pos_z": pos_z,
                    "rot_x": rot_x, "rot_y": rot_y, "rot_z": rot_z, "rot_w": rot_w,
                    "scale": scale,
                }),
            )
            .await?;
        Ok(res.id)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_placed_position(
        &self,
        id: i32,
        pos_x: f32,
        pos_y: f32,
        pos_z: f32,
        rot_x: f32,
        rot_y: f32,
        rot_z: f32,
        rot_w: f32,
        scale: f32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("/v1/house-fixtures/{}/position", id),
                &serde_json::json!({
                    "pos_x": pos_x, "pos_y": pos_y, "pos_z": pos_z,
                    "rot_x": rot_x, "rot_y": rot_y, "rot_z": rot_z, "rot_w": rot_w,
                    "scale": scale,
                }),
            )
            .await
    }

    pub async fn delete_by_id(&self, id: i32) -> Result<(), PersistenceError> {
        self.api.delete(&format!("/v1/house-fixtures/{}", id)).await
    }

    pub async fn get_owned_fixture_ids(
        &self,
        player_guid: u64,
    ) -> Result<Vec<u32>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/house-fixtures/owned-ids",
                player_guid
            ))
            .await?
            .unwrap_or_default())
    }
}
