use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Deserialize)]
struct PlayerGuidResult {
    player_guid: i64,
}

pub struct PlayerSessionRepository {
    api: ApiClient,
}

impl PlayerSessionRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn lookup_player_by_ticket(
        &self,
        ticket: &str,
    ) -> Result<Option<u64>, PersistenceError> {
        let result: Option<PlayerGuidResult> = self
            .api
            .get_opt_query(
                "/v1/sessions/lookup-by-ticket",
                &[("ticket", ticket.to_string())],
            )
            .await?;
        Ok(result.map(|r| r.player_guid as u64))
    }
}
