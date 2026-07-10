use serde::{de::DeserializeOwned, Serialize};

use crate::persistence::config::PersistenceConfig;
use crate::persistence::error::PersistenceError;
use crate::ConfigError;

#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    base_url: String,
    token: String,
}

impl ApiClient {
    pub fn new(cfg: &PersistenceConfig) -> Result<Self, ConfigError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| ConfigError::ParseError(format!("failed to build HTTP client: {e}")))?;
        Ok(Self {
            http,
            base_url: cfg.base_url.trim_end_matches('/').to_string(),
            token: cfg.token.clone(),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    pub async fn get_opt<T: DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<Option<T>, PersistenceError> {
        self.get_opt_query(path, &[]).await
    }

    pub async fn get_opt_query<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Option<T>, PersistenceError> {
        let resp = self
            .http
            .get(self.url(path))
            .bearer_auth(&self.token)
            .query(query)
            .send()
            .await
            .map_err(map_reqwest_err)?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let resp = ensure_success(resp).await?;
        let value = resp.json::<T>().await.map_err(map_reqwest_err)?;
        Ok(Some(value))
    }

    pub async fn post_json<B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<(), PersistenceError> {
        let resp = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(map_reqwest_err)?;
        ensure_success(resp).await.map(|_| ())
    }

    pub async fn post_recv<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, PersistenceError> {
        let resp = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(map_reqwest_err)?;
        let resp = ensure_success(resp).await?;
        resp.json::<T>().await.map_err(map_reqwest_err)
    }

    pub async fn put_recv<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, PersistenceError> {
        let resp = self
            .http
            .put(self.url(path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(map_reqwest_err)?;
        let resp = ensure_success(resp).await?;
        resp.json::<T>().await.map_err(map_reqwest_err)
    }

    pub async fn delete_recv<T: DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T, PersistenceError> {
        let resp = self
            .http
            .delete(self.url(path))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(map_reqwest_err)?;
        let resp = ensure_success(resp).await?;
        resp.json::<T>().await.map_err(map_reqwest_err)
    }

    pub async fn put_json<B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<(), PersistenceError> {
        let resp = self
            .http
            .put(self.url(path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .map_err(map_reqwest_err)?;
        ensure_success(resp).await.map(|_| ())
    }

    pub async fn delete(&self, path: &str) -> Result<(), PersistenceError> {
        let resp = self
            .http
            .delete(self.url(path))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(map_reqwest_err)?;
        ensure_success(resp).await.map(|_| ())
    }
}

fn map_reqwest_err(e: reqwest::Error) -> PersistenceError {
    PersistenceError::api(format!("cwa-legacy-api request failed: {e}"))
}

async fn ensure_success(resp: reqwest::Response) -> Result<reqwest::Response, PersistenceError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    Err(PersistenceError::api(format!(
        "cwa-legacy-api returned {status}: {body}"
    )))
}
