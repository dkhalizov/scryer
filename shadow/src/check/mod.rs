//! The checker: collectors turn what each side did into `Action`s (Tasks 8-9), the
//! matcher pairs them (Task 10), the report shows the pairs (Task 11).

pub mod action;
pub mod matcher;
pub mod report;
pub mod shadow;
pub mod stack;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use url::Url;

/// A read-only HTTP client for one stack service. It can only GET (there is no other
/// method on it), follows no redirect (the key would travel with it) and sends the key as
/// a header, so it is in no URL, log line or error text.
pub struct Http {
    client: reqwest::Client,
    base: String,
    key: Option<(&'static str, String)>,
}

impl Http {
    /// `base` may carry a path prefix (`http://host/sonarr`); `key` is `(header, value)`.
    pub fn new(base: &Url, key: Option<(&'static str, String)>) -> Self {
        Http {
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(60))
                .build()
                .expect("reqwest client"),
            base: base.as_str().trim_end_matches('/').to_string(),
            key,
        }
    }

    /// GET `path` (starting with `/`) and decode the JSON body.
    pub async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let mut req = self.client.get(format!("{}{path}", self.base)).query(query);
        if let Some((name, value)) = &self.key {
            req = req.header(*name, value);
        }
        // Errors carry the path, never the URL: a query can hold a token.
        let res = req
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("GET {path}: {}", e.without_url()))?;
        let status = res.status();
        if !status.is_success() {
            bail!("GET {path}: HTTP {status}");
        }
        let body = res
            .bytes()
            .await
            .map_err(|e| anyhow::anyhow!("GET {path}: {}", e.without_url()))?;
        serde_json::from_slice(&body).with_context(|| format!("GET {path}: decode"))
    }
}
