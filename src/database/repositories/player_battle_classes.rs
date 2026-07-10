use crate::persistence::{ApiClient, PersistenceError};

pub struct PlayerBattleClassesRepository {
    api: ApiClient,
}

impl PlayerBattleClassesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn get_owned_class_ids(
        &self,
        player_guid: u64,
    ) -> Result<Vec<i32>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/battle-classes/owned-ids",
                player_guid
            ))
            .await?
            .unwrap_or_default())
    }

    pub async fn owns_class(
        &self,
        player_guid: u64,
        battle_class_id: i32,
    ) -> Result<bool, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/battle-classes/{}/owns",
                player_guid, battle_class_id
            ))
            .await?
            .unwrap_or(false))
    }

    pub async fn get_progress(
        &self,
        player_guid: u64,
        battle_class_id: i32,
    ) -> Result<Option<(i32, i32, i32)>, PersistenceError> {
        self.api
            .get_opt(&format!(
                "/v1/players/{}/battle-classes/{}/progress",
                player_guid, battle_class_id
            ))
            .await
    }

    pub async fn set_progress(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        class_level: i32,
        xp_in_level: i32,
        total_xp: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!(
                    "/v1/players/{}/battle-classes/{}/progress",
                    player_guid, battle_class_id
                ),
                &serde_json::json!({
                    "class_level": class_level,
                    "xp_in_level": xp_in_level,
                    "total_xp": total_xp,
                }),
            )
            .await
    }

    pub async fn grant_class(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        name_id: i32,
        description_id: i32,
        icon_id: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(
                &format!(
                    "/v1/players/{}/battle-classes/{}/grant",
                    player_guid, battle_class_id
                ),
                &serde_json::json!({
                    "name_id": name_id,
                    "description_id": description_id,
                    "icon_id": icon_id,
                }),
            )
            .await
    }
}
