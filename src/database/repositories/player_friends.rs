use serde::{Deserialize, Serialize};

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FriendEntry {
    pub friend_guid: u64,
    pub friend_name: String,
    pub status: i32,
    pub friend_note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum FriendshipStatus {
    Active = 0,
    Blocked = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddFriendResult {
    Success,
    AlreadyFriends,
    CannotAddSelf,
    PlayerNotFound,
    Blocked,
}

pub struct PlayerFriendsRepository {
    api: ApiClient,
}

impl PlayerFriendsRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn get_friends(
        &self,
        player_guid: u64,
    ) -> Result<Vec<FriendEntry>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/friends", player_guid))
            .await?
            .unwrap_or_default())
    }

    pub async fn get_friend_count(&self, player_guid: u64) -> Result<i32, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/friends/count", player_guid))
            .await?
            .unwrap_or(0))
    }

    pub async fn are_friends(
        &self,
        player1_guid: u64,
        player2_guid: u64,
    ) -> Result<bool, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/friends/{}/are-friends",
                player1_guid, player2_guid
            ))
            .await?
            .unwrap_or(false))
    }

    pub async fn add_mutual_friendship(
        &self,
        player1_guid: u64,
        player1_name: &str,
        player2_guid: u64,
        player2_name: &str,
    ) -> Result<AddFriendResult, PersistenceError> {
        self.api
            .post_recv(
                &format!("/v1/players/{}/friends/mutual", player1_guid),
                &serde_json::json!({
                    "player1_name": player1_name,
                    "player2_guid": player2_guid,
                    "player2_name": player2_name,
                }),
            )
            .await
    }

    pub async fn remove_friendship(
        &self,
        player1_guid: u64,
        player2_guid: u64,
    ) -> Result<bool, PersistenceError> {
        self.api
            .delete_recv(&format!(
                "/v1/players/{}/friends/{}",
                player1_guid, player2_guid
            ))
            .await
    }

    pub async fn update_friend_note(
        &self,
        player_guid: u64,
        friend_guid: u64,
        note: Option<&str>,
    ) -> Result<bool, PersistenceError> {
        self.api
            .put_recv(
                &format!("/v1/players/{}/friends/{}/note", player_guid, friend_guid),
                &serde_json::json!({ "note": note }),
            )
            .await
    }

    pub async fn block_player(
        &self,
        player_guid: u64,
        blocked_guid: u64,
        blocked_name: &str,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(
                &format!("/v1/players/{}/blocked", player_guid),
                &serde_json::json!({ "blocked_guid": blocked_guid, "blocked_name": blocked_name }),
            )
            .await
    }

    pub async fn unblock_player(
        &self,
        player_guid: u64,
        blocked_guid: u64,
    ) -> Result<bool, PersistenceError> {
        self.api
            .delete_recv(&format!(
                "/v1/players/{}/blocked/{}",
                player_guid, blocked_guid
            ))
            .await
    }

    pub async fn get_blocked(
        &self,
        player_guid: u64,
    ) -> Result<Vec<FriendEntry>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/blocked", player_guid))
            .await?
            .unwrap_or_default())
    }

    pub async fn is_blocked(
        &self,
        player_guid: u64,
        target_guid: u64,
    ) -> Result<bool, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/blocked/{}/is-blocked",
                player_guid, target_guid
            ))
            .await?
            .unwrap_or(false))
    }
}
