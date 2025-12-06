#![doc = include_str!("../README.md")]

mod album;
mod artist;
mod playlist;
mod search;
mod track;

pub use album::*;
pub use artist::*;
pub use playlist::*;
pub use search::*;
pub use track::*;

use arc_swap::ArcSwapOption;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt::Display;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;
use strum_macros::{AsRefStr, EnumString};
use ureq::{Agent, config::Config};

pub(crate) static TIDAL_AUTH_API_BASE_URL: &str = "https://auth.tidal.com/v1";
pub(crate) static TIDAL_API_BASE_URL: &str = "https://api.tidal.com/v1";
const INITIAL_BACKOFF_MILLIS: u64 = 100;
const DEFAULT_MAX_BACKOFF_MILLIS: u64 = 5_000;

/// Response from the device authorization endpoint containing the information
/// needed for the user to complete the OAuth2 device flow.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAuthorizationResponse {
    #[serde(rename = "verificationUriComplete")]
    pub url: String,
    pub device_code: String,
    pub expires_in: u64,
    pub user_code: String,
}

/// Represents a Tidal user account with all associated profile information.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct User {
    #[serde(rename = "acceptedEULA")]
    pub accepted_eula: bool,
    pub account_link_created: bool,
    pub address: Option<String>,
    pub apple_uid: Option<String>,
    pub channel_id: u64,
    pub city: Option<String>,
    pub country_code: String,
    pub created: u64,
    pub email: String,
    pub email_verified: bool,
    pub facebook_uid: Option<u64>,
    pub first_name: Option<String>,
    pub full_name: Option<String>,
    pub google_uid: Option<String>,
    pub last_name: Option<String>,
    pub new_user: bool,
    pub nickname: Option<String>,
    pub parent_id: u64,
    pub phone_number: Option<String>,
    pub postalcode: Option<String>,
    pub updated: u64,
    pub us_state: Option<String>,
    pub user_id: u64,
    pub username: String,
}

/// Complete authorization token response from Tidal's OAuth2 endpoint.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AuthzToken {
    #[serde(rename = "access_token")]
    pub access_token: String,
    pub client_name: String,
    #[serde(rename = "expires_in")]
    pub expires_in: i64,
    #[serde(rename = "refresh_token")]
    pub refresh_token: Option<String>,
    pub scope: String,
    #[serde(rename = "token_type")]
    pub token_type: String,
    pub user: User,
    #[serde(rename = "user_id")]
    pub user_id: i64,
}

impl AuthzToken {
    pub fn authz(&self) -> Option<Authz> {
        if let Some(refresh_token) = self.refresh_token.clone() {
            Some(Authz {
                access_token: self.access_token.clone(),
                refresh_token,
                user_id: self.user_id as u64,
                country_code: Some(self.user.country_code.clone()),
            })
        } else {
            None
        }
    }
}

/// Error response from the Tidal API.
#[derive(Debug, Serialize, Clone)]
pub struct TidalApiError {
    pub status: u16,
    pub sub_status: u64,
    pub user_message: String,
}

impl<'de> Deserialize<'de> for TidalApiError {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value: serde_json::Value = serde_json::Value::deserialize(deserializer)?;

        let status = value
            .get("status")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| serde::de::Error::custom("Missing or invalid 'status' field"))?
            as u16;

        let sub_status = value
            .get("sub_status")
            .or_else(|| value.get("subStatus"))
            .and_then(|v| v.as_u64())
            .ok_or_else(|| {
                serde::de::Error::custom("Missing or invalid 'sub_status'/'subStatus' field")
            })?;

        let user_message = value
            .get("user_message")
            .or_else(|| value.get("userMessage"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        Ok(TidalApiError {
            status,
            sub_status,
            user_message,
        })
    }
}

impl Display for TidalApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Tidal API error: {} {} {}",
            self.status, self.sub_status, self.user_message
        )
    }
}

/// Errors that can occur when using the TidalRS library.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("Tidal API error: {0}")]
    TidalApiError(TidalApiError),
    #[error("No authz token available to refresh client authorization")]
    NoAuthzToken,
    #[error(transparent)]
    SerdeJson(#[from] serde_json::Error),
    #[error("No primary streaming URL available")]
    NoPrimaryUrl,
    #[error("Stream initialization error: {0}")]
    StreamInitializationError(String),
    #[error("No access token available - have you authorized the client?")]
    NoAccessTokenAvailable,
    #[error("Track at this playback quality not available, try a lower quality")]
    TrackQualityNotAvailable,
    #[error("User authentication required - please login first")]
    UserAuthenticationRequired,
    #[error("Track {1} not found on playlist {0}")]
    PlaylistTrackNotFound(String, u64),
    #[error("Hit rate limit backoff ceiling of {0}ms without recovery")]
    RateLimitBackoffExceeded(u64),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<ureq::Error> for Error {
    fn from(e: ureq::Error) -> Self {
        Error::Http(e.to_string())
    }
}

/// Callback function type for handling authorization token refresh events.
pub type AuthzCallback = Arc<dyn Fn(Authz) + Send + Sync>;

/// Main client for interacting with the Tidal API.
pub struct TidalClient {
    agent: Agent,
    client_id: String,
    authz: ArcSwapOption<Authz>,
    authz_update_mutex: Mutex<()>,
    country_code: Option<String>,
    locale: Option<String>,
    device_type: Option<DeviceType>,
    on_authz_refresh_callback: Option<AuthzCallback>,
    backoff: Mutex<Option<u64>>,
    max_backoff_millis: Option<u64>,
}

/// Authorization tokens and user information for API access.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Authz {
    pub access_token: String,
    pub refresh_token: String,
    pub user_id: u64,
    pub country_code: Option<String>,
}

impl Authz {
    pub fn new(
        access_token: String,
        refresh_token: String,
        user_id: u64,
        country_code: Option<String>,
    ) -> Self {
        Self {
            access_token,
            refresh_token,
            user_id,
            country_code,
        }
    }
}

impl TidalClient {
    /// Create a new TidalClient with the given client ID.
    pub fn new(client_id: String) -> Self {
        let config = Config::builder()
            .http_status_as_error(false)
            .build();

        Self {
            agent: Agent::new_with_config(config),
            client_id,
            authz: ArcSwapOption::from(None),
            authz_update_mutex: Mutex::new(()),
            country_code: None,
            locale: None,
            device_type: None,
            on_authz_refresh_callback: None,
            backoff: Mutex::new(None),
            max_backoff_millis: None,
        }
    }

    /// Set existing authentication tokens using the builder pattern.
    pub fn with_authz(mut self, authz: Authz) -> Self {
        self.authz = ArcSwapOption::from_pointee(authz);
        self
    }

    /// Set the locale for API requests using the builder pattern.
    pub fn with_locale(mut self, locale: String) -> Self {
        self.locale = Some(locale);
        self
    }

    /// Set the device type for API requests using the builder pattern.
    pub fn with_device_type(mut self, device_type: DeviceType) -> Self {
        self.device_type = Some(device_type);
        self
    }

    /// Set the country code for API requests using the builder pattern.
    pub fn with_country_code(mut self, country_code: String) -> Self {
        self.country_code = Some(country_code);
        self
    }

    /// Set a callback function for authorization token refresh using the builder pattern.
    pub fn with_authz_refresh_callback<F>(mut self, authz_refresh_callback: F) -> Self
    where
        F: Fn(Authz) + Send + Sync + 'static,
    {
        self.on_authz_refresh_callback = Some(Arc::new(authz_refresh_callback));
        self
    }

    /// Set the maximum backoff time in milliseconds for rate limit retries.
    pub fn with_max_backoff_millis(mut self, max_backoff_millis: u64) -> Self {
        self.max_backoff_millis = Some(max_backoff_millis);
        self
    }

    /// Get the current country code for API requests.
    pub fn get_country_code(&self) -> String {
        match &self.country_code {
            Some(country_code) => country_code.clone(),
            None => match &self.get_authz() {
                Some(authz) => authz.country_code.clone().unwrap_or_else(|| "US".into()),
                None => "US".into(),
            },
        }
    }

    /// Get the current locale for API requests.
    pub fn get_locale(&self) -> String {
        self.locale.clone().unwrap_or_else(|| "en_US".into())
    }

    /// Get the current device type for API requests.
    pub fn get_device_type(&self) -> DeviceType {
        self.device_type.unwrap_or(DeviceType::Browser)
    }

    /// Get the current user ID if authenticated.
    pub fn get_user_id(&self) -> Option<u64> {
        self.get_authz().map(|authz| authz.user_id)
    }

    /// Set the country code for API requests.
    pub fn set_country_code(&mut self, country_code: String) {
        self.country_code = Some(country_code);
    }

    /// Set the locale for API requests.
    pub fn set_locale(&mut self, locale: String) {
        self.locale = Some(locale);
    }

    /// Set the device type for API requests.
    pub fn set_device_type(&mut self, device_type: DeviceType) {
        self.device_type = Some(device_type);
    }

    /// Set the maximum backoff time in milliseconds for rate limit retries.
    pub fn set_max_backoff_millis(&mut self, max_backoff_millis: u64) {
        self.max_backoff_millis = Some(max_backoff_millis);
    }

    /// Get the maximum backoff time in milliseconds for rate limit retries.
    pub fn get_max_backoff_millis(&self) -> u64 {
        self.max_backoff_millis.unwrap_or(DEFAULT_MAX_BACKOFF_MILLIS)
    }

    /// Set a callback function to be called when authorization tokens are refreshed.
    pub fn on_authz_refresh<F>(&mut self, f: F)
    where
        F: Fn(Authz) + Send + Sync + 'static,
    {
        self.on_authz_refresh_callback = Some(Arc::new(f));
    }

    /// Get the current authorization tokens.
    pub fn get_authz(&self) -> Option<Arc<Authz>> {
        self.authz.load_full()
    }

    fn refresh_authz(&self) -> Result<(), Error> {
        let _guard = self.authz_update_mutex.lock()
            .unwrap_or_else(|e| e.into_inner());

        let url = format!("{TIDAL_AUTH_API_BASE_URL}/oauth2/token");
        let authz = self.get_authz().ok_or(Error::NoAuthzToken)?;

        let params = serde_json::json!({
            "client_id": &self.client_id,
            "refresh_token": authz.refresh_token,
            "grant_type": "refresh_token",
            "scope": "r_usr w_usr",
        });

        let resp: AuthzToken = self.do_request("POST", &url, Some(params), None)?;

        let new_authz = Authz {
            access_token: resp.access_token,
            refresh_token: resp.refresh_token.unwrap_or_else(|| authz.refresh_token.clone()),
            user_id: resp.user.user_id,
            country_code: authz.country_code.clone().or(Some(resp.user.country_code)),
        };

        self.authz.store(Some(Arc::new(new_authz.clone())));

        if let Some(cb) = &self.on_authz_refresh_callback {
            cb(new_authz);
        }

        Ok(())
    }

    /// Do a request to the given URL.
    pub(crate) fn do_request<T: DeserializeOwned>(
        &self,
        method: &str,
        url: &str,
        params: Option<serde_json::Value>,
        etag: Option<&str>,
    ) -> Result<T, Error> {
        self.await_rate_limit_backoff();

        // Build final URL with query params for GET/DELETE
        let final_url = match method {
            "GET" | "DELETE" => {
                if let Some(ref params) = params {
                    self.build_url_with_query(url, params)
                } else {
                    url.to_string()
                }
            }
            _ => url.to_string(),
        };

        let auth_header = self.get_authz()
            .map(|authz| format!("Bearer {}", authz.access_token));

        let user_agent = "Mozilla/5.0 (Linux; Android 12; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/91.0.4472.114 Safari/537.36";

        let resp = match method {
            "GET" => {
                let mut req = self.agent.get(&final_url);
                if let Some(etag) = etag {
                    req = req.header("If-None-Match", etag);
                }
                if let Some(ref auth) = auth_header {
                    req = req.header("Authorization", auth);
                }
                req = req.header("User-Agent", user_agent);
                req.call()?
            }
            "DELETE" => {
                let mut req = self.agent.delete(&final_url);
                if let Some(etag) = etag {
                    req = req.header("If-None-Match", etag);
                }
                if let Some(ref auth) = auth_header {
                    req = req.header("Authorization", auth);
                }
                req = req.header("User-Agent", user_agent);
                req.call()?
            }
            "POST" => {
                let mut req = self.agent.post(&final_url);
                if let Some(etag) = etag {
                    req = req.header("If-None-Match", etag);
                }
                if let Some(ref auth) = auth_header {
                    req = req.header("Authorization", auth);
                }
                req = req.header("User-Agent", user_agent);
                if let Some(ref params) = params {
                    let form_pairs = self.json_to_form_pairs(params);
                    req.send_form(form_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))?
                } else {
                    req.send_empty()?
                }
            }
            _ => panic!("Invalid method: {}", method),
        };

        let status = resp.status().as_u16();
        let response_etag: Option<String> = resp.headers()
            .get("ETag")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let body = resp.into_body().read_to_string()?;

        let mut value: serde_json::Value = if body.is_empty() {
            serde_json::Value::Null
        } else {
            match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(e) => {
                    log::warn!("JSON parse error: {} - Body: {}", e, body);
                    return Err(Error::TidalApiError(TidalApiError {
                        status,
                        sub_status: 0,
                        user_message: body,
                    }));
                }
            }
        };

        log::trace!("Response from TIDAL: {}", serde_json::to_string_pretty(&value).unwrap());

        if status >= 400 {
            return self.handle_error_status(status, &value, method, url, params, etag);
        }

        self.reset_rate_limit_backoff();

        if let Some(etag) = response_etag {
            if value.get("etag").is_none() {
                value["etag"] = serde_json::Value::String(etag);
            }
        }

        serde_json::from_value(value).map_err(|e| {
            log::warn!("Deserialization error: {}", e);
            Error::SerdeJson(e)
        })
    }

    fn handle_error_status<T: DeserializeOwned>(
        &self,
        status: u16,
        value: &serde_json::Value,
        method: &str,
        url: &str,
        params: Option<serde_json::Value>,
        etag: Option<&str>,
    ) -> Result<T, Error> {
        if status == 429 || status == 500 {
            if self.get_max_backoff_millis() == 0 {
                self.reset_rate_limit_backoff();
            } else {
                self.increase_rate_limit_backoff()?;
                return self.do_request(method, url, params, etag);
            }
        } else {
            self.reset_rate_limit_backoff();
        }

        let tidal_err: TidalApiError = match serde_json::from_value(value.clone()) {
            Ok(e) => e,
            Err(e) => {
                log::warn!("Failed to parse TidalApiError: {}", e);
                return Err(Error::TidalApiError(TidalApiError {
                    status,
                    sub_status: 0,
                    user_message: e.to_string(),
                }));
            }
        };

        if status == 401 && tidal_err.sub_status == 11003 {
            self.refresh_authz()?;
            return self.do_request(method, url, params, etag);
        }

        log::warn!("TIDAL API Error: {:?}", tidal_err);
        Err(Error::TidalApiError(tidal_err))
    }

    fn build_url_with_query(&self, url: &str, params: &serde_json::Value) -> String {
        let mut result = url.to_string();
        if let Some(obj) = params.as_object() {
            let mut first = true;
            for (k, v) in obj {
                let separator = if first { "?" } else { "&" };
                first = false;
                let v_str = match v {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Number(n) => n.to_string(),
                    serde_json::Value::Bool(b) => b.to_string(),
                    _ => continue,
                };
                result.push_str(&format!("{}{}={}", separator, k, urlencoding::encode(&v_str)));
            }
        }
        result
    }

    fn json_to_form_pairs(&self, params: &serde_json::Value) -> Vec<(String, String)> {
        params
            .as_object()
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| {
                        let v_str = match v {
                            serde_json::Value::String(s) => s.clone(),
                            serde_json::Value::Number(n) => n.to_string(),
                            serde_json::Value::Bool(b) => b.to_string(),
                            _ => return None,
                        };
                        Some((k.clone(), v_str))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn await_rate_limit_backoff(&self) {
        if self.get_max_backoff_millis() == 0 {
            return;
        }

        let delay = {
            let guard = self
                .backoff
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard
        };

        if let Some(ms) = delay {
            if ms > 0 {
                sleep(Duration::from_millis(ms));
            }
        }
    }

    fn increase_rate_limit_backoff(&self) -> Result<(), Error> {
        let max_backoff = self.get_max_backoff_millis();

        if max_backoff == 0 {
            return Ok(());
        }

        let mut guard = self
            .backoff
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let next = match *guard {
            Some(current) => current.saturating_mul(2),
            None => INITIAL_BACKOFF_MILLIS,
        };

        if next >= max_backoff {
            *guard = Some(max_backoff);
            return Err(Error::RateLimitBackoffExceeded(max_backoff));
        }

        *guard = Some(next);
        Ok(())
    }

    fn reset_rate_limit_backoff(&self) {
        let mut guard = self
            .backoff
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_some() {
            *guard = None;
        }
    }

    /// Start the OAuth2 device authorization flow.
    pub fn device_authorization(&self) -> Result<DeviceAuthorizationResponse, Error> {
        let url = format!("{TIDAL_AUTH_API_BASE_URL}/oauth2/device_authorization");

        let params = serde_json::json!({
            "client_id": &self.client_id,
            "scope": "r_usr w_usr w_sub",
        });

        let mut resp: DeviceAuthorizationResponse = self
            .do_request("POST", &url, Some(params), None)?;

        resp.url = format!("https://{}", resp.url);

        Ok(resp)
    }

    /// Complete the OAuth2 device authorization flow.
    pub fn authorize(
        &self,
        device_code: &str,
        client_secret: &str,
    ) -> Result<AuthzToken, Error> {
        let url = format!("{TIDAL_AUTH_API_BASE_URL}/oauth2/token");

        let params = serde_json::json!({
            "client_id": &self.client_id,
            "client_secret": client_secret,
            "device_code": device_code,
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "scope": "r_usr w_usr w_sub",
        });

        let resp: AuthzToken = self.do_request("POST", &url, Some(params), None)?;

        let authz = Authz {
            access_token: resp.access_token.clone(),
            refresh_token: resp
                .refresh_token
                .clone()
                .expect("No refresh token received from Tidal after authorization"),
            user_id: resp.user.user_id,
            country_code: match &self.country_code {
                Some(country_code) => Some(country_code.clone()),
                None => Some(resp.user.country_code.clone()),
            },
        };

        self.authz.store(Some(Arc::new(authz)));

        Ok(resp)
    }
}

/// Device type for API requests.
#[derive(
    Debug, Serialize, Deserialize, Default, EnumString, AsRefStr, PartialEq, Eq, Clone, Copy,
)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum DeviceType {
    #[default]
    Browser,
}

/// Audio quality levels available for streaming.
#[derive(Debug, Serialize, Deserialize, EnumString, AsRefStr, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum AudioQuality {
    Low,
    High,
    Lossless,
    HiResLossless,
}

/// Sort order for listing operations.
#[derive(Debug, Serialize, Deserialize, EnumString, AsRefStr, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum Order {
    Date,
}

/// Direction for sorting operations.
#[derive(Debug, Serialize, Deserialize, EnumString, AsRefStr, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum OrderDirection {
    Asc,
    Desc,
}

/// Media metadata associated with tracks and albums.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaMetadata {
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Types of resources available in the Tidal API.
#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ResourceType {
    Artist,
    Album,
    Track,
    Video,
    Playlist,
    UserProfile,
}

impl ResourceType {
    pub fn as_str(&self) -> &str {
        match self {
            ResourceType::Artist => "ARTIST",
            ResourceType::Album => "ALBUM",
            ResourceType::Track => "TRACK",
            ResourceType::Video => "VIDEO",
            ResourceType::Playlist => "PLAYLIST",
            ResourceType::UserProfile => "USER_PROFILE",
        }
    }
}

impl std::str::FromStr for ResourceType {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "ARTIST" | "ARTISTS" => Ok(ResourceType::Artist),
            "ALBUM" | "ALBUMS" => Ok(ResourceType::Album),
            "TRACK" | "TRACKS" => Ok(ResourceType::Track),
            "VIDEO" | "VIDEOS" => Ok(ResourceType::Video),
            "PLAYLIST" | "PLAYLISTS" => Ok(ResourceType::Playlist),
            "USER_PROFILE" | "USER_PROFILES" => Ok(ResourceType::UserProfile),
            _ => Err(()),
        }
    }
}

impl From<String> for ResourceType {
    fn from(s: String) -> Self {
        s.parse().unwrap()
    }
}

impl From<&str> for ResourceType {
    fn from(s: &str) -> Self {
        s.parse().unwrap()
    }
}

/// A unified resource type that can represent any Tidal content.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Resource {
    Artists(Artist),
    Albums(Album),
    Tracks(Track),
    Playlists(Playlist),
    Videos(serde_json::Value),
    UserProfiles(serde_json::Value),
}

impl Resource {
    pub fn id(&self) -> String {
        match self {
            Resource::Artists(artist) => artist.id.to_string(),
            Resource::Albums(album) => album.id.to_string(),
            Resource::Tracks(track) => track.id.to_string(),
            Resource::Playlists(playlist) => playlist.uuid.to_string(),
            Resource::Videos(video) => video
                .get("id")
                .unwrap_or(&serde_json::Value::Null)
                .to_string(),
            Resource::UserProfiles(user_profile) => user_profile
                .get("id")
                .unwrap_or(&serde_json::Value::Null)
                .to_string(),
        }
    }
}

/// A paginated list response from the Tidal API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct List<T> {
    pub items: Vec<T>,
    pub offset: usize,
    pub limit: usize,
    #[serde(rename = "totalNumberOfItems")]
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(default)]
    pub etag: Option<String>,
}

impl<T> List<T> {
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn num_left(&self) -> usize {
        let current_batch_size = self.items.len();
        self.total - self.offset - current_batch_size
    }
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            offset: 0,
            limit: 0,
            total: 0,
            etag: None,
        }
    }
}

pub(crate) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Option::deserialize(deserializer).map(|opt| opt.unwrap_or_default())
}