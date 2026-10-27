

use crate::persistence::{ApiClient, PersistenceError};
use serde::{Deserialize, Serialize};

pub const PACK_ITEM_IDS: [u32; 2] = [190000, 190001];

#[derive(Clone, Serialize)]
pub struct PurchasePackRequest {
    pub purchase_id: String,
    pub item_guid: u32,
    pub quantity: u32,
    pub expected_unit_price: u32,
    pub expected_credits: u32,
}

#[derive(Deserialize)]
pub struct PurchasePackResult {
    pub credits: u32,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct RedeemCreditResult {
    pub instance_number: i32,
    pub credits: u32,
    pub awarded_credits: u32,
    pub replayed: bool,
}
#[derive(Clone)]
pub struct CardAssaultRepository {
    api: ApiClient,
}

impl CardAssaultRepository {
    pub fn new(api: ApiClient) -> Self {
        Self { api }
    }

    pub async fn pack_counts(&self, guid: u64) -> Result<[u32; 2], PersistenceError> {
        self.api
            .get_opt(&format!("/v1/players/{guid}/card-assault/pack-counts"))
            .await?
            .ok_or_else(|| PersistenceError::api("Pack summary unavailable"))
    }
    pub async fn login_packs(&self, guid: u64) -> Result<[u32; 2], PersistenceError> {
        self.api
            .post_recv(
                &format!("/v1/players/{guid}/card-assault/pack-counts"),
                &serde_json::json!({}),
            )
            .await
    }

    pub async fn purchase(
        &self,
        guid: u64,
        body: &PurchasePackRequest,
    ) -> Result<PurchasePackResult, PersistenceError> {
        self.api
            .post_recv(&format!("/v1/players/{guid}/card-assault/purchases"), body)
            .await
    }
    pub async fn redeem_credit(
        &self,
        guid: u64,
        instance: i32,
        archetype: i32,
        credits: u32,
    ) -> Result<RedeemCreditResult, PersistenceError> {
        self.api.post_recv(&format!("/v1/players/{guid}/card-assault/credit-redemptions"),
            &serde_json::json!({"instance_number":instance,"archetype_id":archetype,"expected_credits":credits})).await
    }
}
