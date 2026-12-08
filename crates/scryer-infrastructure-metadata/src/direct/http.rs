//! Provider HTTP for the direct adapter: one rate-limited client per provider,
//! status classification, and errors that never carry a body, header or key.

use std::time::Duration;

use reqwest::StatusCode;
use scryer_application::AppError;
use scryer_outbound_http::{
    HostRpsProfile, OutboundHttpClient, OutboundHttpError, RateLimitRegistry, RequestPolicy,
    generic_reqwest_client,
};

pub(crate) struct Secret(String);

impl Secret {
    pub(crate) fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(redacted)")
    }
}

#[derive(Debug)]
pub(crate) enum Fetched<T> {
    Found(T),
    NotFound,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Classified {
    Success,
    NotFound,
    Unauthorized,
    Failure,
}

/// Only a provider 404 means "missing"; every other non-2xx is a failure
/// (outage rule), and 401 is told apart so TVDB can log in again once.
pub(crate) fn classify(status: StatusCode) -> Classified {
    match status.as_u16() {
        404 => Classified::NotFound,
        401 => Classified::Unauthorized,
        _ if status.is_success() => Classified::Success,
        _ => Classified::Failure,
    }
}

#[derive(Debug)]
pub(crate) enum HttpFailure {
    Unauthorized,
    /// `"<provider> <label>: <status|timeout|transport|decode>"`.
    Failed(String),
}

impl From<HttpFailure> for AppError {
    fn from(failure: HttpFailure) -> Self {
        match failure {
            HttpFailure::Unauthorized => AppError::Repository(
                "direct metadata: provider refused the credentials (401)".into(),
            ),
            HttpFailure::Failed(message) => {
                AppError::Repository(format!("direct metadata: {message}"))
            }
        }
    }
}

pub(crate) struct ProviderHttp {
    http: OutboundHttpClient,
    provider: &'static str,
    rps: HostRpsProfile,
    timeout: Duration,
    max_retries: u32,
}

impl ProviderHttp {
    pub(crate) fn new(
        provider: &'static str,
        rps: HostRpsProfile,
        timeout: Duration,
        max_retries: u32,
    ) -> Self {
        Self {
            http: OutboundHttpClient::new(generic_reqwest_client(), RateLimitRegistry::isolated()),
            provider,
            rps,
            timeout,
            max_retries,
        }
    }

    fn failed(&self, label: &str, what: &str) -> HttpFailure {
        HttpFailure::Failed(format!("{} {label}: {what}", self.provider))
    }

    /// The error's `Display` is never used: reqwest errors print the URL.
    fn send_failure(&self, label: &str, error: &OutboundHttpError) -> HttpFailure {
        let what = match error {
            OutboundHttpError::Transport { source, .. } if source.is_timeout() => "timeout",
            OutboundHttpError::RateLimited(_) => "429",
            _ => "transport",
        };
        self.failed(label, what)
    }

    fn policy(&self, policy: RequestPolicy) -> RequestPolicy {
        // A 429 cooldown longer than one request's timeout fails fast instead of
        // holding the caller (outage rule: the call is an `Err`).
        policy
            .with_max_retries(self.max_retries)
            .with_max_inline_cooldown_wait(self.timeout)
            .with_host_rps_limit(self.provider, self.rps)
    }

    pub(crate) async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        label: &'static str,
        url: &str,
        query: &[(&str, String)],
        bearer: Option<&Secret>,
    ) -> Result<Fetched<T>, HttpFailure> {
        let url =
            reqwest::Url::parse_with_params(url, query).map_err(|_| self.failed(label, "url"))?;
        let response = self
            .http
            .send(
                self.policy(RequestPolicy::safe_read(self.provider, label)),
                || {
                    let request = self.http.client().get(url.clone()).timeout(self.timeout);
                    match bearer {
                        Some(secret) => request.bearer_auth(secret.expose()),
                        None => request,
                    }
                },
            )
            .await
            .map_err(|error| self.send_failure(label, &error))?;
        let status = response.status();
        match classify(status) {
            Classified::Success => response
                .json::<T>()
                .await
                .map(Fetched::Found)
                .map_err(|_| self.failed(label, "decode")),
            Classified::NotFound => Ok(Fetched::NotFound),
            Classified::Unauthorized => Err(HttpFailure::Unauthorized),
            Classified::Failure => Err(self.failed(label, status.as_str())),
        }
    }

    /// A 404 here is a failure, not "missing": POST targets are fixed endpoints.
    pub(crate) async fn post_json<B: serde::Serialize + Sync, T: serde::de::DeserializeOwned>(
        &self,
        label: &'static str,
        url: &str,
        body: &B,
    ) -> Result<T, HttpFailure> {
        let url = reqwest::Url::parse(url).map_err(|_| self.failed(label, "url"))?;
        let response = self
            .http
            .send(
                self.policy(RequestPolicy::explicit_mutation_retry(self.provider, label)),
                || {
                    self.http
                        .client()
                        .post(url.clone())
                        .timeout(self.timeout)
                        .json(body)
                },
            )
            .await
            .map_err(|error| self.send_failure(label, &error))?;
        let status = response.status();
        match classify(status) {
            Classified::Success => response
                .json::<T>()
                .await
                .map_err(|_| self.failed(label, "decode")),
            Classified::Unauthorized => Err(HttpFailure::Unauthorized),
            Classified::NotFound | Classified::Failure => Err(self.failed(label, status.as_str())),
        }
    }
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
