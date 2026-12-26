//! fork (P166): the Telegram notification channel, built in instead of a plugin.
//!
//! The bot token is part of the request URL, so nothing here may log or return
//! that URL. Errors carry only the HTTP status and Telegram's own description.

use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Url;
use reqwest::header::CONTENT_TYPE;
use scryer_application::{
    AppError, AppResult, NotificationClient, NotificationPayload, PluginFailureReason,
};
use scryer_domain::{ConfigFieldDef, ConfigFieldType};
use scryer_outbound_http::{
    OutboundHttpClient, OutboundHttpError, RateLimitRegistry, RequestPolicy,
    no_redirect_reqwest_client,
};

pub(crate) const PROVIDER_TYPE: &str = "telegram";
pub(crate) const DISPLAY_NAME: &str = "Telegram";
pub(crate) const DESCRIPTION: &str = "Sends notifications to a Telegram chat through your own bot.";

const API_BASE: &str = "https://api.telegram.org";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest rate limit a send waits out. Ordinary events are sent only once, so
/// giving up on a short one would lose them.
const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_secs(60);
/// Telegram counts message length in UTF-16 units.
const MAX_MESSAGE_UNITS: usize = 4096;

pub(crate) fn config_fields() -> Vec<ConfigFieldDef> {
    let field = |key: &str, label: &str, field_type, help_text: &str| ConfigFieldDef {
        key: key.to_string(),
        label: label.to_string(),
        field_type,
        required: true,
        help_text: Some(help_text.to_string()),
        ..Default::default()
    };
    vec![
        field(
            "bot_token",
            "Bot token",
            ConfigFieldType::Password,
            "In Telegram, write /newbot to @BotFather and paste the token it gives you.",
        ),
        field(
            "chat_id",
            "Chat ID",
            ConfigFieldType::String,
            "A number, not a name. Send your bot a message first, or it cannot write to you.",
        ),
    ]
}

pub(crate) struct TelegramNotificationClient {
    send_url: Url,
    chat_id: String,
    http: OutboundHttpClient,
}

impl TelegramNotificationClient {
    pub(crate) fn from_config_json(config_json: &str) -> Option<Self> {
        Self::with_base(API_BASE, config_json)
    }

    fn with_base(base: &str, config_json: &str) -> Option<Self> {
        let config = crate::loader::parse_config_json_entries(config_json).ok()?;
        let value = |key: &str| config.get(key).filter(|value| !value.is_empty());
        let mut send_url = Url::parse(base).ok()?;
        // As a path segment, whatever was typed as a token cannot change the
        // host, the path or the query.
        send_url
            .path_segments_mut()
            .ok()?
            .pop_if_empty()
            .push(&format!("bot{}", value("bot_token")?))
            .push("sendMessage");
        Some(Self {
            send_url,
            chat_id: value("chat_id")?.clone(),
            http: OutboundHttpClient::new(no_redirect_reqwest_client(), RateLimitRegistry::new()),
        })
    }
}

/// Plain text, so nothing in a title needs escaping.
fn message_text(payload: &NotificationPayload) -> String {
    let text = format!("{}\n\n{}", payload.summary_title, payload.summary_message);
    let text = text.trim();
    if text.encode_utf16().count() <= MAX_MESSAGE_UNITS {
        return text.to_string();
    }
    let mut units = 1; // the ellipsis
    let mut cut: String = text
        .chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= MAX_MESSAGE_UNITS
        })
        .collect();
    cut.push('…');
    cut
}

async fn json_body(response: reqwest::Response) -> Option<serde_json::Value> {
    serde_json::from_slice(&response.bytes().await.ok()?).ok()
}

#[async_trait]
impl NotificationClient for TelegramNotificationClient {
    async fn send_notification(&self, payload: &NotificationPayload) -> AppResult<()> {
        let body = serde_json::json!({
            "chat_id": self.chat_id,
            "text": message_text(payload),
            "link_preview_options": { "is_disabled": true },
        })
        .to_string();
        // No retry in the client: after a lost answer it would send twice.
        let policy = RequestPolicy::no_retry(PROVIDER_TYPE, "telegram_send_message")
            .without_redirects()
            .with_max_inline_cooldown_wait(MAX_RATE_LIMIT_WAIT);
        // Telegram says in the body how long to wait; the header may be missing.
        let asked_wait = &OnceLock::new();
        let mut waited = false;
        let result = loop {
            let result = self
                .http
                .send_with_rate_limit_and_dispatch_observer(
                    policy.clone(),
                    || {
                        self.http
                            .client()
                            .post(self.send_url.clone())
                            .timeout(REQUEST_TIMEOUT)
                            .header(CONTENT_TYPE, "application/json")
                            .body(body.clone())
                    },
                    |refusal| async move {
                        if let Some(seconds) = json_body(refusal)
                            .await
                            .and_then(|body| body["parameters"]["retry_after"].as_u64())
                        {
                            let _ = asked_wait.set(Duration::from_secs(seconds));
                        }
                    },
                    |_| Ok(()),
                )
                .await;
            // Only a 429 is sent again: it says the message was not taken.
            let wait = match &result {
                Err(OutboundHttpError::RateLimited(limit)) if !waited => {
                    asked_wait.get().copied().or(limit.retry_after)
                }
                _ => None,
            };
            match wait.filter(|wait| *wait <= MAX_RATE_LIMIT_WAIT) {
                Some(wait) => {
                    waited = true;
                    tokio::time::sleep(wait).await;
                }
                None => break result,
            }
        };
        let response = result.map_err(|error| match error {
            OutboundHttpError::Transport { source, .. } => AppError::native_client_failed(
                PluginFailureReason::UpstreamUnavailable,
                format!("Telegram could not be reached: {}", source.without_url()),
            ),
            other => AppError::native_client_failed(
                PluginFailureReason::RateLimited,
                format!("Telegram did not take the message: {other}"),
            ),
        })?;

        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let description = json_body(response)
            .await
            .and_then(|body| Some(body.get("description")?.as_str()?.to_string()))
            .unwrap_or_else(|| "no reason given".to_string());
        Err(AppError::native_client_failed(
            PluginFailureReason::for_http_status(status),
            format!("Telegram refused the message ({status}): {description}"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TOKEN: &str = "111:invented-token";

    fn payload(title: &str, message: &str) -> NotificationPayload {
        NotificationPayload {
            summary_title: title.to_string(),
            summary_message: message.to_string(),
            ..crate::notification_adapter::component_routing_tests::test_payload()
        }
    }

    fn client(base: &str) -> TelegramNotificationClient {
        let config = serde_json::json!({ "bot_token": TOKEN, "chat_id": "-42" }).to_string();
        TelegramNotificationClient::with_base(base, &config).expect("client")
    }

    #[tokio::test]
    async fn sends_title_and_message_as_plain_text() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!("/bot{TOKEN}/sendMessage")))
            .and(body_json(serde_json::json!({
                "chat_id": "-42",
                "text": "Left <the> list\n\n*Harbour* & \"Lights\"_",
                "link_preview_options": { "is_disabled": true },
            })))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"ok":true}"#))
            .expect(1)
            .mount(&server)
            .await;

        client(&server.uri())
            .send_notification(&payload("Left <the> list", "*Harbour* & \"Lights\"_"))
            .await
            .expect("sent");
    }

    #[tokio::test]
    async fn a_short_rate_limit_is_waited_out_once_and_a_long_one_is_not() {
        let limited = |seconds: u64| {
            ResponseTemplate::new(429).set_body_string(format!(
                r#"{{"ok":false,"error_code":429,"description":"Too Many Requests","parameters":{{"retry_after":{seconds}}}}}"#
            ))
        };
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(limited(2))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let started = std::time::Instant::now();
        client(&server.uri())
            .send_notification(&payload("a", "b"))
            .await
            .expect("sent after the wait");
        assert!(started.elapsed() >= Duration::from_secs(2));

        for (refusal, requests) in [
            // Refused again after the wait: no third try.
            (limited(1), 2),
            (limited(61), 1),
            // Last: the client keeps the header's wait for the whole host.
            (
                ResponseTemplate::new(429).insert_header("retry-after", "61"),
                1,
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(refusal)
                .expect(requests)
                .mount(&server)
                .await;
            let error = client(&server.uri())
                .send_notification(&payload("a", "b"))
                .await
                .expect_err("rate limited");
            assert_eq!(
                error.plugin_failure().expect("typed failure").reason,
                PluginFailureReason::RateLimited
            );
        }
    }

    #[tokio::test]
    async fn failures_say_why_without_the_token() {
        let log = tempfile::NamedTempFile::new().expect("log file");
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(Mutex::new(log.reopen().expect("log handle")))
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_string(
                r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#,
            ))
            .mount(&server)
            .await;
        let refused = client(&server.uri())
            .send_notification(&payload("a", "b"))
            .await
            .expect_err("refused");
        assert!(refused.to_string().contains("chat not found"), "{refused}");

        // Nothing listens on the discard port.
        let unreachable = client("http://127.0.0.1:9")
            .send_notification(&payload("a", "b"))
            .await
            .expect_err("unreachable");
        assert!(
            unreachable.to_string().contains("could not be reached"),
            "{unreachable}"
        );

        tracing::debug!("capture works");
        let logged = std::fs::read_to_string(log.path()).expect("log");
        assert!(logged.contains("capture works"));
        for text in [
            format!("{refused} {refused:?}"),
            format!("{unreachable} {unreachable:?}"),
            logged,
        ] {
            assert!(!text.contains("invented-token"), "{text}");
        }
    }

    #[test]
    fn a_long_message_is_cut_to_what_telegram_accepts() {
        // Each of these is one character but two UTF-16 units.
        let text = message_text(&payload("t", &"🎬".repeat(3000)));
        assert!(text.encode_utf16().count() <= MAX_MESSAGE_UNITS);
        assert!(text.encode_utf16().count() >= MAX_MESSAGE_UNITS - 2);
        assert!(text.ends_with("🎬…"));
    }

    #[test]
    fn a_typed_token_cannot_change_where_the_request_goes() {
        let config = r#"{"bot_token":"1:x/../../y?z#","chat_id":"1"}"#;
        let client = TelegramNotificationClient::from_config_json(config).expect("client");
        assert_eq!(client.send_url.host_str(), Some("api.telegram.org"));
        assert!(client.send_url.path().ends_with("/sendMessage"));
        assert_eq!(client.send_url.query(), None);
        assert!(TelegramNotificationClient::from_config_json(r#"{"chat_id":"1"}"#).is_none());
    }
}
