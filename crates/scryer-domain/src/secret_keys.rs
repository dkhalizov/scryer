//! fork (P146): which setting names hold a login. The plugin host, the API and
//! the diagnostics bundle ask here, so a value one of them hides is hidden by
//! all of them.

/// A setting name without its separators and case: `X-Api-Key` is `xapikey`.
pub fn normalized_config_key(key: &str) -> String {
    key.chars()
        .filter(|c| !matches!(c, '_' | '-' | '.' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

const SECRET_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "passcode",
    "passkey",
    "rsspass",
    "staffpass",
    "torrentpass",
    "userpass",
    "secret",
    "token",
    "apikey",
    "authkey",
    "rsskey",
    "privatekey",
    "authorization",
    "cookie",
    "credential",
    "sessionid",
    "signature",
    "2fa",
    // A tracker definition's own settings as one JSON text; any of them can be
    // a login.
    "extrafielddatajson",
];

/// Too short or too common to look for inside a longer name: `first_pass` is a
/// count in our own log. `passan` is how a tracker definition names the answer
/// to the security question.
const SECRET_NAMES: &[&str] = &[
    "auth", "key", "pass", "passan", "pwd", "sid", "session", "jwt", "pin",
];

/// Checkboxes of tracker definitions about freeleech tokens, not logins.
const PLAIN_NAMES: &[&str] = &["usetoken", "usefltokens"];

/// Whether a setting's name says that its value is a login.
pub fn is_secret_config_key(key: &str) -> bool {
    let key = normalized_config_key(key);
    !PLAIN_NAMES.contains(&key.as_str())
        && (SECRET_NAMES.contains(&key.as_str())
            || SECRET_WORDS.iter().any(|word| key.contains(word)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_name_says_whether_its_value_is_a_login() {
        for key in [
            "api_key",
            "X-Api-Key",
            "password",
            "pass",
            "userpass",
            "rss_pass",
            "torrent_pass",
            "staffpass",
            "passan",
            "passkey",
            "Pass Key",
            "rsskey",
            "authkey",
            "auth",
            "pwd",
            "sid",
            "session",
            "session.id",
            "jwt",
            "pin",
            "2facode",
            "2fa_code",
            "alt2fatoken",
            "csrf_token",
            "cookie",
            "private_key",
            "credentials",
            "signature",
            "client_secret",
            "extra_field_data_json",
        ] {
            assert!(is_secret_config_key(key), "{key}");
        }
        for key in [
            "definition",
            "definition_yaml",
            "base_url",
            "api_path",
            "apiurl",
            "additional_params",
            "username",
            "useragent",
            "cardigannCaptcha",
            "uploader",
            "sort",
            "type",
            "category",
            "freeleech",
            "usetoken",
            "use_fl_tokens",
            "bypass",
            "passive_mode",
            "passed",
            "first_pass",
            "files_imported_this_pass",
            "keywords",
            "author",
            "pinned",
            "sessions",
        ] {
            assert!(!is_secret_config_key(key), "{key}");
        }
    }
}
