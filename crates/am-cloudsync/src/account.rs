//! Turns on the cloud library of the account ("AddComputer").
//!
//! Flow of `CloudLibraryManager::SendCloudAddComputerRequest`:
//!
//! 1. URL from the bag, key `cloud-add-computer`
//!    (`https://buy.itunes.apple.com/commerce/music/cloudLibrary/enable`),
//!    with the query parameter `guid=<machineGUID>`;
//! 2. a plist body with 4 keys (`CreateStoreRequestDictionary`):
//!    `protocol-version`=1, `min-compatible-version`=1, `itunes-version`,
//!    `itunes-platform`;
//! 3. answer: a dictionary with `status` (int, 0 = ok) and the `cloud-info`
//!    one, with the `cuid` (and the `troveid` if already subscribed) that the
//!    server assigns and the next update request needs.

use crate::error::CloudSyncError;
use crate::genius;
use plist::Value;

/// The `cloud-info` dictionary of the answer to enable.
#[derive(Debug, Clone)]
pub struct CloudAccountInfo {
    /// CUID assigned by the server (key `cuid`).
    pub cuid: String,
    /// Trove ID of the match subscription, if there is one (key `troveid`).
    pub troveid: Option<String>,
}

impl CloudAccountInfo {
    /// Reads the data from the `cloud-info` dictionary of the answer.
    pub fn from_response(response: &Value) -> Option<Self> {
        let cloud_info = response
            .as_dictionary()?
            .get("cloud-info")?
            .as_dictionary()?;
        let cuid = cloud_info.get("cuid")?.as_string()?.to_string();
        let troveid = cloud_info
            .get("troveid")
            .and_then(Value::as_string)
            .map(str::to_string);
        Some(Self { cuid, troveid })
    }
}

/// Body common to the Store requests (`CreateStoreRequestDictionary`).
pub fn store_request_body() -> Value {
    let mut dict = plist::Dictionary::new();
    dict.insert(
        "protocol-version".into(),
        Value::Integer(plist::Integer::from(1)),
    );
    dict.insert(
        "min-compatible-version".into(),
        Value::Integer(plist::Integer::from(1)),
    );
    dict.insert(
        "itunes-version".into(),
        Value::String(genius::PROTOCOL_VERSION.into()),
    );
    dict.insert(
        "itunes-platform".into(),
        Value::String(genius::CLIENT_PLATFORM.into()),
    );
    Value::Dictionary(dict)
}

/// Turns on the cloud library and returns the whole answer.
pub async fn enable_cloud_library(
    http: &reqwest::Client,
    bag_url: &str,
    machine_guid: &str,
    headers: &[(String, String)],
) -> Result<Value, CloudSyncError> {
    let url = format!("{bag_url}?guid={machine_guid}");
    let body = store_request_body();
    genius::post_plist(http, &url, headers, &body).await
}

/// One server challenge, bound to the Store account and device. The URL may
/// contain a one-use token. Keep it in memory and out of logs and UI messages.
pub struct Authorization {
    url: reqwest::Url,
    account: String,
    device: String,
    pub message: String,
}

impl std::fmt::Debug for Authorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Authorization([REDACTED])")
    }
}

impl Authorization {
    pub(crate) fn approved_url(
        self,
        store: &am_auth::store::StoreSession,
    ) -> Result<reqwest::Url, CloudSyncError> {
        if self.account.is_empty()
            || self.device.is_empty()
            || self.account != store.dsid
            || self.device != store.guid
        {
            return Err(CloudSyncError::SignIn("account or device changed".into()));
        }
        Ok(self.url)
    }
}

/// A dialog always stops the caller, including when the previous prompt was
/// approved. Never treat a new action or a malformed dialog as prior consent.
pub fn library_reply(
    response: &Value,
    store: &am_auth::store::StoreSession,
) -> Result<CloudAccountInfo, CloudSyncError> {
    if let Some(dialog) = response.as_dictionary().and_then(|d| d.get("dialog")) {
        let invalid = || CloudSyncError::Plist("unrecognized cloud library dialog".into());
        let dialog = dialog.as_dictionary().ok_or_else(invalid)?;
        let action = dialog
            .get("okButtonAction")
            .and_then(Value::as_dictionary)
            .ok_or_else(invalid)?;
        if dialog.get("kind").and_then(Value::as_string) != Some("authorization")
            || action.get("kind").and_then(Value::as_string) != Some("Goto")
        {
            return Err(invalid());
        }
        let raw = action
            .get("url")
            .and_then(Value::as_string)
            .ok_or_else(invalid)?;
        let url = am_auth::http::trusted_url(raw, |host| {
            host == "buy.itunes.apple.com" || host.ends_with("-buy.itunes.apple.com")
        })?;
        let message = ["message", "explanation"]
            .iter()
            .filter_map(|key| dialog.get(*key).and_then(Value::as_string))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(CloudSyncError::AuthorizationRequired(Box::new(
            Authorization {
                url,
                account: store.dsid.clone(),
                device: store.guid.clone(),
                message,
            },
        )));
    }
    CloudAccountInfo::from_response(response)
        .ok_or_else(|| CloudSyncError::Rejected("missing cloud library information".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_is_one_use_and_bound_to_the_original_account() {
        let store = am_auth::store::StoreSession::new("device", "account", "token", "us");
        let reply = |url: &str| {
            let dialog = serde_json::json!({"dialog": {
                "kind":"authorization", "message":"Allow library access?",
                "okButtonAction":{"kind":"Goto", "url":url}
            }});
            let value = plist::to_value(&dialog).unwrap();
            library_reply(&value, &store)
        };
        let url = "https://buy.itunes.apple.com/approve?xToken=secret";
        let Err(CloudSyncError::AuthorizationRequired(request)) = reply(url) else {
            panic!("missing prompt")
        };
        assert_eq!(request.message, "Allow library access?");
        assert!(!format!("{request:?}").contains("secret"));
        assert_eq!(request.approved_url(&store).unwrap().as_str(), url);
        let Err(CloudSyncError::AuthorizationRequired(request)) = reply(url) else {
            panic!("second prompt skipped")
        };
        let other = am_auth::store::StoreSession::new("device", "other", "token", "us");
        assert!(request.approved_url(&other).is_err());
        for bad in [
            "https://buy.itunes.apple.com.example/",
            "http://buy.itunes.apple.com/",
            "https://other.itunes.apple.com/",
        ] {
            assert!(matches!(reply(bad), Err(CloudSyncError::Auth(_))));
        }
    }

    #[test]
    fn store_body_has_four_keys() {
        let body = store_request_body();
        let dict = body.as_dictionary().unwrap();
        assert_eq!(dict.len(), 4);
        assert_eq!(
            dict.get("protocol-version").unwrap().as_signed_integer(),
            Some(1)
        );
        assert_eq!(
            dict.get("itunes-version").unwrap().as_string(),
            Some(genius::PROTOCOL_VERSION)
        );
    }

    #[test]
    fn extracts_account_info_from_response() {
        let value = Value::from_reader(std::io::Cursor::new(
            br#"<plist version="1.0"><dict>
                <key>status</key><integer>0</integer>
                <key>cloud-info</key>
                <dict>
                    <key>cuid</key><string>CUID123</string>
                    <key>troveid</key><string>TROVE456</string>
                    <key>code</key><integer>0</integer>
                </dict>
            </dict></plist>"#,
        ))
        .unwrap();
        let info = CloudAccountInfo::from_response(&value).unwrap();
        assert_eq!(info.cuid, "CUID123");
        assert_eq!(info.troveid.as_deref(), Some("TROVE456"));
    }

    #[test]
    fn missing_cloud_info_is_none() {
        let value = Value::Boolean(false);
        assert!(CloudAccountInfo::from_response(&value).is_none());
    }
}
