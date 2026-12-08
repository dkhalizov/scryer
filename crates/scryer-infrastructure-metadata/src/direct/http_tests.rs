use std::time::Duration;

use reqwest::StatusCode;
use scryer_outbound_http::HostRpsProfile;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{Classified, Fetched, HttpFailure, ProviderHttp, Secret, classify};

#[test]
fn classify_404_is_missing_and_everything_else_fails() {
    let status = |code: u16| StatusCode::from_u16(code).unwrap();
    assert_eq!(classify(status(200)), Classified::Success);
    assert_eq!(classify(status(204)), Classified::Success);
    assert_eq!(classify(status(404)), Classified::NotFound);
    assert_eq!(classify(status(401)), Classified::Unauthorized);
    for code in [400, 403, 429, 500, 502, 503] {
        assert_eq!(classify(status(code)), Classified::Failure, "{code}");
    }
}

#[test]
fn secret_debug_is_redacted() {
    assert!(!format!("{:?}", Secret::new("abc-secret")).contains("abc-secret"));
}

#[tokio::test]
async fn provider_error_omits_body_and_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/movie/910001"))
        .respond_with(ResponseTemplate::new(500).set_body_string("leak-marker"))
        .mount(&server)
        .await;
    let http = ProviderHttp::new(
        "tmdb",
        HostRpsProfile::unthrottled(),
        Duration::from_millis(500),
        0,
    );

    let result = http
        .get_json::<serde_json::Value>(
            "movie",
            &format!("{}/movie/910001", server.uri()),
            &[("language", "en-US".to_string())],
            Some(&Secret::new("tok-xyz")),
        )
        .await;

    match result {
        Err(HttpFailure::Failed(message)) => {
            assert!(!message.contains("leak-marker"), "{message}");
            assert!(!message.contains("tok-xyz"), "{message}");
            assert!(message.contains("500"), "{message}");
        }
        Err(HttpFailure::Unauthorized) => panic!("500 read as unauthorized"),
        Ok(Fetched::Found(_)) => panic!("500 read as found"),
        Ok(Fetched::NotFound) => panic!("500 read as missing"),
    }
}
