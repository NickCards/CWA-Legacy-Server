use serde::{de::DeserializeOwned, Serialize};

use crate::persistence::config::PersistenceConfig;
use crate::persistence::error::PersistenceError;
use crate::ConfigError;

fn http_client(timeout: std::time::Duration) -> Result<reqwest::Client, ConfigError> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(2))
        .timeout(timeout)
        .pool_max_idle_per_host(16)
        .build()
        .map_err(|_| ConfigError::ParseError("Failed to build persistence HTTP client".into()))
}

#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    base_url: String,
    token: String,
}

impl ApiClient {
    pub fn new(cfg: &PersistenceConfig) -> Result<Self, ConfigError> {
        let origin = reqwest::Url::parse(&cfg.base_url)
            .map_err(|_| ConfigError::ParseError("Invalid persistence origin".into()))?;
        if !matches!(origin.scheme(), "http" | "https") || origin.host_str().is_none()
            || !origin.username().is_empty() || origin.password().is_some()
            || origin.query().is_some() || origin.fragment().is_some() || origin.path() != "/"
        {
            return Err(ConfigError::ParseError("Invalid persistence origin".into()));
        }
        let http = http_client(std::time::Duration::from_secs(15))?;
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
    PersistenceError::api(if e.is_timeout() {
        "Persistence request timed out"
    } else if e.is_decode() {
        "Persistence response could not be decoded"
    } else {
        "Persistence request failed"
    })
}

async fn ensure_success(resp: reqwest::Response) -> Result<reqwest::Response, PersistenceError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    Err(PersistenceError::Http {
        status: status.as_u16(),
        message: "Request rejected by persistence service".into(),
    })
}

#[cfg(test)]
mod security_tests {
    use super::*;
    use axum::{routing::get, Router};
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

    #[tokio::test]
    async fn redirect_is_not_followed_and_error_body_is_not_exposed() {
        let hits = Arc::new(AtomicUsize::new(0));
        let downstream = hits.clone();
        let app = Router::new()
            .route("/redirect", get(|| async { axum::response::Redirect::temporary("/secret") }))
            .route("/secret", get(move || { let hits = downstream.clone(); async move {
                hits.fetch_add(1, Ordering::SeqCst); "private upstream details"
            }}))
            .route("/rejected", get(|| async { (axum::http::StatusCode::CONFLICT, "private upstream details") }));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let client = ApiClient::new(&PersistenceConfig {
            base_url: format!("http://{}", listener.local_addr().unwrap()),
            token: uuid::Uuid::new_v4().to_string(),
        }).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for path in ["/redirect", "/rejected"] {
            let error = client.get_opt::<serde_json::Value>(path).await.unwrap_err();
            assert!(!error.to_string().contains("private upstream details"));
            assert!(matches!(error, PersistenceError::Http { status: 307 | 409, .. }));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn stalled_upstream_is_bounded_and_does_not_expose_ticket() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        let client = http_client(std::time::Duration::from_millis(100)).unwrap();
        let error = client.get(format!("http://{address}/session"))
            .query(&[("ticket", "synthetic-sensitive-fixture")]).send().await.unwrap_err();
        assert!(error.is_timeout());
        let message = map_reqwest_err(error).to_string();
        assert!(!message.contains("synthetic-sensitive-fixture"));
        assert!(!message.contains(&address.to_string()));
        server.abort();
    }
}
