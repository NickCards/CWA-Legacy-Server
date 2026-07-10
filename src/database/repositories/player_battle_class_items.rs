use serde::{Deserialize, Serialize};

use crate::game_server::packets::item::EquipmentSlot;
use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerBattleClassItemData {
    pub id: i32,
    pub player_guid: u64,
    pub battle_class_id: i32,
    pub equipment_slot: i32,
    pub item_guid: u32,
    pub category: i32,
}

pub struct PlayerBattleClassItemsRepository {
    api: ApiClient,
}

impl PlayerBattleClassItemsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn create(
        &self,
        item_data: &PlayerBattleClassItemData,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(
                &format!("/v1/players/{}/battle-class-items", item_data.player_guid),
                item_data,
            )
            .await
    }

    pub async fn get_by_player_and_class(
        &self,
        player_guid: u64,
        battle_class_id: i32,
    ) -> Result<Vec<PlayerBattleClassItemData>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/battle-class-items/{}",
                player_guid, battle_class_id
            ))
            .await?
            .unwrap_or_default())
    }

    pub async fn upsert_equipment(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        equipment_slot: i32,
        item_guid: u32,
        category: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!(
                    "/v1/players/{}/battle-class-items/{}/equipment",
                    player_guid, battle_class_id
                ),
                &serde_json::json!({
                    "equipment_slot": equipment_slot,
                    "item_guid": item_guid,
                    "category": category,
                }),
            )
            .await
    }

    pub async fn remove_equipment(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        equipment_slot: i32,
    ) -> Result<(), PersistenceError> {
        self.api
            .delete(&format!(
                "/v1/players/{}/battle-class-items/{}/slot/{}",
                player_guid, battle_class_id, equipment_slot
            ))
            .await
    }

    pub async fn update_inventory_equipped_status(
        &self,
        player_guid: u64,
        item_guid: u32,
        is_equipped: bool,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!("/v1/players/{}/inventory/equipped-status", player_guid),
                &serde_json::json!({ "item_guid": item_guid, "is_equipped": is_equipped }),
            )
            .await
    }

    pub async fn delete_by_player(&self, player_guid: u64) -> Result<(), PersistenceError> {
        self.api
            .delete(&format!("/v1/players/{}/battle-class-items", player_guid))
            .await
    }

    pub async fn get_equipped_items(
        &self,
        player_guid: u64,
        battle_class_id: i32,
    ) -> Result<
        std::collections::BTreeMap<EquipmentSlot, PlayerBattleClassItemData>,
        PersistenceError,
    > {
        let items = self
            .get_by_player_and_class(player_guid, battle_class_id)
            .await?;
        let mut equipped_map = std::collections::BTreeMap::new();
        for item in items {
            if let Some(slot) = EquipmentSlot::from_database_id(item.equipment_slot) {
                equipped_map.insert(slot, item);
            }
        }
        Ok(equipped_map)
    }

    pub async fn equip_item(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        slot: EquipmentSlot,
        item_guid: u32,
        category: i32,
    ) -> Result<(), PersistenceError> {
        self.upsert_equipment(
            player_guid,
            battle_class_id,
            slot.to_database_id(),
            item_guid,
            category,
        )
        .await
    }

    pub async fn unequip_slot(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        slot: EquipmentSlot,
    ) -> Result<(), PersistenceError> {
        self.remove_equipment(player_guid, battle_class_id, slot.to_database_id())
            .await
    }

    pub async fn is_slot_equipped(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        slot: EquipmentSlot,
    ) -> Result<bool, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/battle-class-items/{}/slot/{}/equipped",
                player_guid,
                battle_class_id,
                slot.to_database_id()
            ))
            .await?
            .unwrap_or(false))
    }

    pub async fn get_equipped_item(
        &self,
        player_guid: u64,
        battle_class_id: i32,
        slot: EquipmentSlot,
    ) -> Result<Option<PlayerBattleClassItemData>, PersistenceError> {
        self.api
            .get_opt(&format!(
                "/v1/players/{}/battle-class-items/{}/slot/{}",
                player_guid,
                battle_class_id,
                slot.to_database_id()
            ))
            .await
    }
}
