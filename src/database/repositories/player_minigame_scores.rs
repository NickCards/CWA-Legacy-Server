use serde::{Deserialize, Serialize};

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerMinigameScoreData {
    pub player_guid: u64,
    pub minigame_id: i32,
    pub high_score: i64,
    pub times_played: i32,
    pub total_play_time_seconds: i32,
    pub last_played_date: i64,
    pub personal_rank: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LeaderboardEntry {
    pub rank_position: i32,
    pub player_guid: u64,
    pub player_name: String,
    pub high_score: i64,
    pub achieved_date: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlayerMinigameStageRow {
    pub player_guid: u64,
    pub stage_guid: i32,
    pub is_unlocked: Option<bool>,
    pub is_completed: bool,
    pub completion_date: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpsertScoreResult {
    pub is_new_high: bool,
    pub previous_high_score: i64,
    pub new_high_score: i64,
    pub times_played: i32,
    pub personal_rank: i32,
}

pub struct PlayerMinigameScoresRepository {
    api: ApiClient,
}

impl PlayerMinigameScoresRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn get_player_scores(
        &self,
        player_guid: u64,
    ) -> Result<Vec<PlayerMinigameScoreData>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/minigame-scores", player_guid))
            .await?
            .unwrap_or_default())
    }

    pub async fn get_player_score_for_stage(
        &self,
        player_guid: u64,
        minigame_id: i32,
    ) -> Result<Option<PlayerMinigameScoreData>, PersistenceError> {
        self.api
            .get_opt(&format!(
                "/v1/players/{}/minigame-scores/{}",
                player_guid, minigame_id
            ))
            .await
    }

    pub async fn upsert_score(
        &self,
        player_guid: u64,
        player_name: &str,
        minigame_id: i32,
        score: i64,
        play_time_delta_seconds: i32,
    ) -> Result<UpsertScoreResult, PersistenceError> {
        self.api
            .post_recv(
                &format!("/v1/players/{}/minigame-scores/upsert", player_guid),
                &serde_json::json!({
                    "player_name": player_name,
                    "minigame_id": minigame_id,
                    "score": score,
                    "play_time_delta_seconds": play_time_delta_seconds,
                }),
            )
            .await
    }

    pub async fn get_top_scores(
        &self,
        minigame_id: i32,
        limit: i32,
    ) -> Result<Vec<LeaderboardEntry>, PersistenceError> {
        Ok(self
            .api
            .get_opt_query(
                &format!("/v1/minigames/{}/leaderboard", minigame_id),
                &[("limit", limit.to_string())],
            )
            .await?
            .unwrap_or_default())
    }

    pub async fn get_personal_rank(
        &self,
        player_guid: u64,
        minigame_id: i32,
    ) -> Result<i32, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!(
                "/v1/players/{}/minigame-scores/{}/rank",
                player_guid, minigame_id
            ))
            .await?
            .unwrap_or(0))
    }

    pub async fn get_stages_for_player(
        &self,
        player_guid: u64,
    ) -> Result<Vec<PlayerMinigameStageRow>, PersistenceError> {
        Ok(self
            .api
            .get_opt(&format!("/v1/players/{}/minigame-stages", player_guid))
            .await?
            .unwrap_or_default())
    }

    pub async fn mark_stage_completed(
        &self,
        player_guid: u64,
        stage_guid: i32,
        completed_at: i64,
    ) -> Result<(), PersistenceError> {
        self.api
            .post_json(
                &format!("/v1/players/{}/minigame-stages/complete", player_guid),
                &serde_json::json!({ "stage_guid": stage_guid, "completed_at": completed_at }),
            )
            .await
    }

    #[allow(dead_code)]
    pub async fn set_stage_unlock_override(
        &self,
        player_guid: u64,
        stage_guid: i32,
        unlocked: Option<bool>,
    ) -> Result<(), PersistenceError> {
        self.api
            .put_json(
                &format!(
                    "/v1/players/{}/minigame-stages/unlock-override",
                    player_guid
                ),
                &serde_json::json!({ "stage_guid": stage_guid, "unlocked": unlocked }),
            )
            .await
    }
}
