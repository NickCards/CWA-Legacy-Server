use serde::{Deserialize, Serialize};

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerInventoryData {
    pub id: i32,
    pub player_guid: u64,
    pub item_id: i32,
    pub quantity: i32,
    pub is_equipped: bool,
    pub equipment_slot: Option<i32>,
    pub item_guid: u64,
    pub tint: i32,
    pub num_consumed: i32,
    pub last_use_time: u64,
    pub market_data_type: i32,
}

#[derive(Debug, Deserialize)]
struct QuantityResult {
    quantity: i32,
}

pub struct PlayerInventoryRepository {
    api: ApiClient,
}

impl PlayerInventoryRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn create(
        &self,
        inventory_data: &PlayerInventoryData,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(
                &format!("/v1/players/{}/inventory", inventory_data.player_guid),
                inventory_data,
            )
            .await
    }

    pub async fn get_by_player_guid(
        &self,
        player_guid: u64,
    ) -> Result<Vec<PlayerInventoryData>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/inventory", player_guid))
            .await?
            .unwrap_or_default())
    }

    pub async fn update_quantity(
        &self,
        player_guid: u64,
        item_guid: u64,
        new_quantity: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("/v1/players/{}/inventory/quantity", player_guid),
                &serde_json::json!({ "item_guid": item_guid, "quantity": new_quantity }),
            )
            .await
    }

    pub async fn add_item(
        &self,
        player_guid: u64,
        item_id: i32,
        quantity: i32,
        item_guid: u64,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(
                &format!("/v1/players/{}/inventory/add-item", player_guid),
                &serde_json::json!({ "item_id": item_id, "quantity": quantity, "item_guid": item_guid }),
            )
            .await
    }

    pub async fn add_or_increment(
        &self,
        player_guid: u64,
        item_id: i32,
        quantity: i32,
        item_guid: u64,
    ) -> Result<i32, PersistenceError> {
        let res: QuantityResult = self
            .api
            .post_recv(
                &format!("/v1/players/{}/inventory/add-or-increment", player_guid),
                &serde_json::json!({ "item_id": item_id, "quantity": quantity, "item_guid": item_guid }),
            )
            .await?;
        Ok(res.quantity)
    }

    pub async fn decrement_by_item_id(
        &self,
        player_guid: u64,
        item_id: i32,
    ) -> Result<i32, PersistenceError> {
        let res: QuantityResult = self
            .api
            .post_recv(
                &format!("/v1/players/{}/inventory/decrement", player_guid),
                &serde_json::json!({ "item_id": item_id }),
            )
            .await?;
        Ok(res.quantity)
    }

    pub async fn increment_by_item_id(
        &self,
        player_guid: u64,
        item_id: i32,
    ) -> Result<i32, PersistenceError> {
        self.add_or_increment(player_guid, item_id, 1, item_id as u64)
            .await
    }

    pub async fn remove_item(
        &self,
        player_guid: u64,
        item_guid: u64,
    ) -> Result<(), PersistenceError> {
        self.api
            .delete(&format!(
                "/v1/players/{}/inventory/item/{}",
                player_guid, item_guid
            ))
            .await
    }

    pub async fn get_owned_item_ids(&self, player_guid: u64) -> Result<Vec<u32>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/inventory/owned-item-ids",
                player_guid
            ))
            .await?
            .unwrap_or_default())
    }
}
