use serde::{Deserialize, Serialize};

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerAppearanceData {
    pub player_guid: u64,
    pub body_model: i32,
    pub head_model: String,
    pub hair_model: String,
    pub hair_color: i32,
    pub eye_color: i32,
    pub skin_tone: String,
    pub face_paint: String,
    pub facial_hair: String,
    pub head_customization_id: i32,
    pub hair_style_customization_id: i32,
    pub skin_tone_customization_id: i32,
    pub face_design_customization_id: i32,
    pub model_customization_id: i32,
}

pub struct PlayerAppearanceRepository {
    api: ApiClient,
}

impl PlayerAppearanceRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    fn base(player_guid: u64) -> String {
        format!("/v1/players/{}/appearance", player_guid)
    }

    pub async fn create(
        &self,
        appearance_data: &PlayerAppearanceData,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(&Self::base(appearance_data.player_guid), appearance_data)
            .await
    }

    pub async fn get_by_player_guid(
        &self,
        player_guid: u64,
    ) -> Result<Option<PlayerAppearanceData>, PersistenceError> {
        self.api.get_opt(&Self::base(player_guid)).await
    }

    pub async fn update(
        &self,
        appearance_data: &PlayerAppearanceData,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(&Self::base(appearance_data.player_guid), appearance_data)
            .await
    }

    pub async fn delete(&self, player_guid: u64) -> Result<(), PersistenceError> {
        self.api.delete(&Self::base(player_guid)).await
    }

    pub async fn update_head_model(
        &self,
        player_guid: u64,
        head_model: &str,
        head_customization_id: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/head-model", Self::base(player_guid)),
                &serde_json::json!({
                    "head_model": head_model,
                    "head_customization_id": head_customization_id,
                }),
            )
            .await
    }

    pub async fn update_hair_style(
        &self,
        player_guid: u64,
        hair_model: &str,
        hair_style_customization_id: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/hair-style", Self::base(player_guid)),
                &serde_json::json!({
                    "hair_model": hair_model,
                    "hair_style_customization_id": hair_style_customization_id,
                }),
            )
            .await
    }

    pub async fn update_skin_tone(
        &self,
        player_guid: u64,
        skin_tone: &str,
        skin_tone_customization_id: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/skin-tone", Self::base(player_guid)),
                &serde_json::json!({
                    "skin_tone": skin_tone,
                    "skin_tone_customization_id": skin_tone_customization_id,
                }),
            )
            .await
    }

    pub async fn update_face_pattern(
        &self,
        player_guid: u64,
        face_paint: &str,
        face_design_customization_id: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/face-pattern", Self::base(player_guid)),
                &serde_json::json!({
                    "face_paint": face_paint,
                    "face_design_customization_id": face_design_customization_id,
                }),
            )
            .await
    }

    pub async fn update_body_model(
        &self,
        player_guid: u64,
        body_model: i32,
        model_customization_id: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/body-model", Self::base(player_guid)),
                &serde_json::json!({
                    "body_model": body_model,
                    "model_customization_id": model_customization_id,
                }),
            )
            .await
    }

    pub async fn update_hair_color(
        &self,
        player_guid: u64,
        hair_color: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/hair-color", Self::base(player_guid)),
                &serde_json::json!({ "hair_color": hair_color }),
            )
            .await
    }

    pub async fn update_eye_color(
        &self,
        player_guid: u64,
        eye_color: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/eye-color", Self::base(player_guid)),
                &serde_json::json!({ "eye_color": eye_color }),
            )
            .await
    }

    pub async fn update_facial_hair(
        &self,
        player_guid: u64,
        facial_hair: &str,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("{}/facial-hair", Self::base(player_guid)),
                &serde_json::json!({ "facial_hair": facial_hair }),
            )
            .await
    }
}
