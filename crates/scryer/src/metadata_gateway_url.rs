//! Resolves the metadata gateway (SMG) GraphQL endpoint once at startup.
//!
//! fork (P161): there is no built-in endpoint. The environment value is used when
//! it is usable, and otherwise there is no gateway and nothing is contacted.
//! Compose files routinely quote the environment value, and those quotes used to
//! survive into the URL, which left every metadata operation failing with an
//! opaque transport error and nothing
//! naming the setting at fault. Resolution here is forgiving about the quoting an
//! operator actually writes, but it says so in the log, and it refuses to hand a
//! value that is not an absolute http(s) URL downstream.

use url::Url;

pub(crate) const METADATA_GATEWAY_URL_ENV: &str = "SCRYER_METADATA_GATEWAY_GRAPHQL_URL";

/// The single metadata gateway endpoint this process uses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MetadataGatewayUrl {
    value: String,
}

impl MetadataGatewayUrl {
    pub(crate) fn from_env() -> Option<Self> {
        Self::from_setting(std::env::var(METADATA_GATEWAY_URL_ENV).ok().as_deref())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.value
    }

    pub(crate) fn into_string(self) -> String {
        self.value
    }

    /// An unset or empty setting is not a configuration error — it means
    /// "no gateway". A value that is set but unusable is reported before it
    /// is dropped, because the alternative is what issue #166 hit: an operator
    /// watching metadata fail with no way to tell which setting did it. The
    /// value itself never reaches the log, since a URL can carry credentials in
    /// its userinfo or query.
    fn from_setting(raw: Option<&str>) -> Option<Self> {
        let trimmed = raw.unwrap_or_default().trim();
        if trimmed.is_empty() {
            return None;
        }

        let unquoted = strip_surrounding_quotes(trimmed).trim();
        if unquoted.is_empty() {
            return None;
        }
        if unquoted.len() != trimmed.len() {
            tracing::warn!(
                setting = METADATA_GATEWAY_URL_ENV,
                "metadata gateway URL is wrapped in quotes; using the unquoted value"
            );
        }

        match validated(unquoted) {
            Ok(value) => Some(Self { value }),
            Err(reason) => {
                tracing::error!(
                    setting = METADATA_GATEWAY_URL_ENV,
                    reason,
                    "metadata gateway URL is unusable; ignoring it"
                );
                None
            }
        }
    }
}

/// Returns the operator's own string when it is an absolute http(s) URL, so a
/// working configuration reaches the gateway client byte for byte as before,
/// and the reason it was refused otherwise.
fn validated(candidate: &str) -> Result<String, &'static str> {
    let url = Url::parse(candidate).map_err(|_| "the value is not an absolute URL")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("the scheme is not http or https");
    }
    if url.host_str().is_none() {
        return Err("the URL has no host");
    }
    Ok(candidate.to_string())
}

/// Removes exactly one matching pair of surrounding quotes, which is the shape
/// `KEY="value"` produces once the shell has handed the value over.
fn strip_surrounding_quotes(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() < 2 {
        return value;
    }

    let (first, last) = (bytes[0], bytes[bytes.len() - 1]);
    let matched_pair = (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'');
    if matched_pair {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::MetadataGatewayUrl;

    const GATEWAY: &str = "https://smg.example.test/graphql";

    fn resolved(value: Option<&str>) -> Option<String> {
        MetadataGatewayUrl::from_setting(value).map(MetadataGatewayUrl::into_string)
    }

    #[test]
    fn nothing_configured_means_no_gateway() {
        assert_eq!(resolved(None), None);
    }

    #[test]
    fn keeps_a_bare_environment_value() {
        assert_eq!(resolved(Some(GATEWAY)), Some(GATEWAY.to_string()));
    }

    #[test]
    fn strips_surrounding_double_quotes() {
        assert_eq!(
            resolved(Some(&format!("\"{GATEWAY}\""))),
            Some(GATEWAY.to_string())
        );
    }

    #[test]
    fn strips_surrounding_single_quotes() {
        assert_eq!(
            resolved(Some(&format!("'{GATEWAY}'"))),
            Some(GATEWAY.to_string())
        );
    }

    #[test]
    fn trims_whitespace_around_and_inside_the_quotes() {
        let quoted = format!("  \"  {GATEWAY}  \"  ");
        assert_eq!(resolved(Some(&quoted)), Some(GATEWAY.to_string()));
    }

    #[test]
    fn empty_environment_value_means_no_gateway() {
        assert_eq!(resolved(Some("")), None);
        assert_eq!(resolved(Some("\"\"")), None);
    }

    #[test]
    fn relative_value_is_ignored_instead_of_panicking() {
        assert_eq!(resolved(Some("smg.example.test/graphql")), None);
    }

    #[test]
    fn non_http_scheme_is_ignored() {
        assert_eq!(resolved(Some("file:///tmp/graphql")), None);
    }

    #[test]
    fn unmatched_quotes_are_left_alone_and_rejected() {
        let mismatched = format!("\"{GATEWAY}'");
        assert_eq!(resolved(Some(&mismatched)), None);
    }

    #[test]
    fn text_after_a_closing_quote_is_not_stripped() {
        let trailing = format!("\"{GATEWAY}\"extra");
        assert_eq!(resolved(Some(&trailing)), None);
    }
}
