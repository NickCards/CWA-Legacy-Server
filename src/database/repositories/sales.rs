use serde::Deserialize;

use crate::persistence::{ApiClient, PersistenceError};

#[derive(Debug, Clone, Deserialize)]
pub struct SaleEntry {
    pub item_group_guid: u32,
    pub members_cost_expression: String,
}

pub struct SalesRepository {
    api: ApiClient,
}

impl SalesRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn fetch_all(&self) -> Result<Vec<SaleEntry>, PersistenceError> {
        Ok(self.api.get_opt("/v1/sales").await?.unwrap_or_default())
    }
}
