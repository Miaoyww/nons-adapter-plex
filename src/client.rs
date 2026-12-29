use crate::{Error, Host, Response, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

pub const LIBRARY_IDENTIFIER: &str = "com.plexapp.plugins.library";
const CLIENT_NAME: &str = "NonsPlayer";
const CLIENT_VERSION: &str = "0.1.0";
const REQUEST_TIMEOUT_MS: u32 = 15_000;
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub url: String,
    pub token: String,
    pub machine_id: String,
    pub username: String,
    pub friendly_name: String,
    pub library_id: String,
    pub library_title: String,
}

impl Credentials {
    pub fn new(base_url: &str, token: &str) -> Result<Self> {
        let url = normalize_url(base_url)?;
        let token = token.trim();
        if !valid_token(token) {
            return Err(Error::new("invalidData", "credentials.token"));
        }
        Ok(Self {
            url,
            token: token.into(),
            machine_id: String::new(),
            username: String::new(),
            friendly_name: String::new(),
            library_id: String::new(),
            library_title: String::new(),
        })
    }

    pub fn with_server(
        mut self,
        machine_id: &str,
        username: &str,
        friendly_name: &str,
        library_id: &str,
        library_title: &str,
    ) -> Result<Self> {
        let machine_id = machine_id.trim();
        let library_id = library_id.trim();
        if !valid_id(machine_id) {
            return Err(Error::new("invalidData", "credentials.machine-id"));
        }
        if !valid_id(library_id) {
            return Err(Error::new("invalidData", "credentials.library-id"));
        }
        let friendly_name = friendly_name.trim();
        let username = username.trim();
        if friendly_name.len() > 256 || username.len() > 256 || library_title.len() > 256 {
            return Err(Error::new("invalidData", "credentials.label"));
        }
        let host = Url::parse(&self.url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| "Plex".to_owned());
        self.machine_id = machine_id.into();
        self.username = username.into();
        self.friendly_name = if friendly_name.is_empty() {
            host
        } else {
            friendly_name.into()
        };
        self.library_id = library_id.into();
        self.library_title = library_title.trim().into();
        Ok(self)
    }

    pub fn account_id(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"nons-plex\0");
        hash.update(self.url.as_bytes());
        hash.update([0]);
        hash.update(self.machine_id.as_bytes());
        hash.update([0]);
        hash.update(self.username.as_bytes());
        hex(&hash.finalize())
    }

    pub fn display_name(&self) -> String {
        if self.username.is_empty() {
            self.friendly_name.clone()
        } else {
            format!("{} @ {}", self.username, self.friendly_name)
        }
    }

    pub fn client_identifier(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"nons-plex-client\0");
        hash.update(self.account_id().as_bytes());
        let digest = hex(&hash.finalize());
        format!("nons-plex-{}", &digest[..24])
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|_| Error::new("internal", "credentials.encode"))
    }

    pub fn load(host: &impl Host) -> Result<Self> {
        let bytes = host.credential_read()?;
        if bytes.is_empty() {
            return Err(Error::new("unauthenticated", "credentials.missing"));
        }
        let credentials: Self = serde_json::from_slice(&bytes)
            .map_err(|_| Error::new("invalidData", "credentials.decode"))?;
        if normalize_url(&credentials.url).ok().as_deref() != Some(credentials.url.as_str())
            || !valid_token(&credentials.token)
            || !valid_id(&credentials.machine_id)
            || !valid_id(&credentials.library_id)
        {
            return Err(Error::new("invalidData", "credentials.content"));
        }
        Ok(credentials)
    }
}

pub struct Client<'a, H: Host> {
    host: &'a H,
    credentials: &'a Credentials,
}

impl<'a, H: Host> Client<'a, H> {
    pub fn new(host: &'a H, credentials: &'a Credentials) -> Self {
        Self { host, credentials }
    }

    fn auth_headers(&self) -> Vec<(String, String)> {
        vec![
            ("Accept".into(), "application/json".into()),
            ("X-Plex-Token".into(), self.credentials.token.clone()),
            (
                "X-Plex-Client-Identifier".into(),
                self.credentials.client_identifier(),
            ),
            ("X-Plex-Product".into(), CLIENT_NAME.into()),
            ("X-Plex-Version".into(), CLIENT_VERSION.into()),
            ("X-Plex-Platform".into(), "Desktop".into()),
            ("X-Plex-Device-Name".into(), CLIENT_NAME.into()),
            ("X-Plex-Language".into(), "zh-CN".into()),
        ]
    }

    fn token_header(&self) -> Vec<(String, String)> {
        vec![("X-Plex-Token".into(), self.credentials.token.clone())]
    }

    fn request(&self, method: &str, path: &str, params: &[(&str, String)]) -> Result<Value> {
        let url = endpoint_url(&self.credentials.url, path, params)?;
        let response = self
            .host
            .http(
                method,
                &url,
                self.auth_headers(),
                Vec::new(),
                true,
                REQUEST_TIMEOUT_MS,
            )
            .map_err(|error| error.with_class("network"))?;
        decode_response(response).map(unwrap_container)
    }

    pub fn root(&self) -> Result<Value> {
        self.request("GET", "/", &[])
    }

    pub fn sections(&self) -> Result<Value> {
        self.request("GET", "/library/sections", &[])
    }

    fn library_path(&self, library_id: &str, suffix: &str) -> Result<String> {
        let library_id = checked_id(library_id)?;
        Ok(format!("/library/sections/{library_id}/{suffix}"))
    }

    pub fn library_items(
        &self,
        library_id: &str,
        item_type: &str,
        params: &[(&str, String)],
    ) -> Result<Value> {
        let mut query = Vec::with_capacity(params.len() + 1);
        query.push(("type", item_type.to_owned()));
        query.extend(params.iter().map(|(key, value)| (*key, value.clone())));
        self.request("GET", &self.library_path(library_id, "all")?, &query)
    }

    pub fn metadata(&self, id: &str) -> Result<Value> {
        self.request(
            "GET",
            &format!("/library/metadata/{}", checked_id(id)?),
            &[],
        )
    }

    pub fn children(&self, id: &str, offset: usize, limit: usize) -> Result<Value> {
        self.request(
            "GET",
            &format!("/library/metadata/{}/children", checked_id(id)?),
            &[
                ("X-Plex-Container-Start", offset.to_string()),
                ("X-Plex-Container-Size", limit.to_string()),
            ],
        )
    }

    pub fn playlists(&self, offset: usize, limit: usize) -> Result<Value> {
        self.request(
            "GET",
            "/playlists",
            &[
                ("playlistType", "audio".into()),
                ("X-Plex-Container-Start", offset.to_string()),
                ("X-Plex-Container-Size", limit.to_string()),
            ],
        )
    }

    pub fn playlist(&self, id: &str) -> Result<Value> {
        self.request("GET", &format!("/playlists/{}", checked_id(id)?), &[])
    }

    pub fn playlist_items(&self, id: &str, offset: usize, limit: usize) -> Result<Value> {
        self.request(
            "GET",
            &format!("/playlists/{}/items", checked_id(id)?),
            &[
                ("X-Plex-Container-Start", offset.to_string()),
                ("X-Plex-Container-Size", limit.to_string()),
            ],
        )
    }

    pub fn rate(&self, id: &str, liked: bool) -> Result<Value> {
        let id = checked_id(id)?;
        self.request(
            "PUT",
            "/:/rate",
            &[
                ("key", id),
                ("identifier", LIBRARY_IDENTIFIER.into()),
                ("rating", if liked { "10" } else { "-1" }.into()),
            ],
        )
    }

    pub fn scrobble(&self, id: &str) -> Result<Value> {
        let id = checked_id(id)?;
        self.request(
            "GET",
            "/:/scrobble",
            &[("key", id), ("identifier", LIBRARY_IDENTIFIER.into())],
        )
    }

    fn server_uri(&self, metadata: &str) -> Result<String> {
        if !valid_id(&self.credentials.machine_id) {
            return Err(Error::new("unauthenticated", "credentials.machine-id"));
        }
        Ok(format!(
            "server://{}/{}/library/metadata/{}",
            self.credentials.machine_id, LIBRARY_IDENTIFIER, metadata
        ))
    }

    pub fn create_playlist(&self, title: &str) -> Result<Value> {
        self.request(
            "POST",
            "/playlists",
            &[
                ("type", "audio".into()),
                ("title", title.to_owned()),
                ("smart", "0".into()),
                ("uri", self.server_uri("")?),
            ],
        )
    }

    pub fn update_playlist(&self, id: &str, title: &str, summary: &str) -> Result<Value> {
        self.request(
            "PUT",
            &format!("/playlists/{}", checked_id(id)?),
            &[("title", title.into()), ("summary", summary.into())],
        )
    }

    pub fn delete_playlist(&self, id: &str) -> Result<Value> {
        self.request("DELETE", &format!("/playlists/{}", checked_id(id)?), &[])
    }

    pub fn add_playlist_item(&self, playlist_id: &str, track_id: &str) -> Result<Value> {
        let playlist_id = checked_id(playlist_id)?;
        let track_id = checked_id(track_id)?;
        self.request(
            "PUT",
            &format!("/playlists/{playlist_id}/items"),
            &[("uri", self.server_uri(&track_id)?)],
        )
    }

    pub fn delete_playlist_item(&self, playlist_id: &str, item_id: &str) -> Result<Value> {
        self.request(
            "DELETE",
            &format!(
                "/playlists/{}/items/{}",
                checked_id(playlist_id)?,
                checked_id(item_id)?
            ),
            &[],
        )
    }

    pub fn cover_url(&self, reference: &str, size_px: Option<u32>) -> Result<String> {
        let reference = checked_resource_path(reference)?;
        let mut params = vec![
            ("url", reference),
            ("minSize", "1".into()),
            ("upscale", "1".into()),
        ];
        if let Some(size_px) = size_px {
            params.push(("width", size_px.to_string()));
            params.push(("height", size_px.to_string()));
        }
        endpoint_url(&self.credentials.url, "/photo/:/transcode", &params)
    }

    pub fn stream_url(&self, part_key: &str) -> Result<String> {
        let path = checked_resource_path(part_key)?;
        endpoint_url(&self.credentials.url, &path, &[("download", "0".into())])
    }

    pub fn image_headers(&self) -> Vec<(String, String)> {
        self.token_header()
    }

    pub fn playback_headers(&self) -> Vec<(String, String)> {
        let mut headers = self.token_header();
        headers.push((
            "X-Plex-Client-Identifier".into(),
            self.credentials.client_identifier(),
        ));
        headers
    }
}

pub fn ping(host: &impl Host, credentials: &Credentials) -> Result<(Value, Value)> {
    let client = Client::new(host, credentials);
    let root = client.root()?;
    let sections = client.sections()?;
    Ok((root, sections))
}

pub fn normalize_url(input: &str) -> Result<String> {
    let input = input.trim();
    if input.is_empty() || input.len() > 2048 {
        return Err(Error::new("invalidData", "server-url"));
    }
    let mut url = Url::parse(input).map_err(|_| Error::new("invalidData", "server-url"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::new("invalidData", "server-url"));
    }
    let mut path = url.path().trim_end_matches('/').to_owned();
    for suffix in ["/web/index.html", "/web"] {
        if path.ends_with(suffix) {
            path.truncate(path.len() - suffix.len());
            break;
        }
    }
    url.set_path(if path.is_empty() { "/" } else { &path });
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string().trim_end_matches('/').to_owned())
}

fn endpoint_url(base_url: &str, path: &str, params: &[(&str, String)]) -> Result<String> {
    if !path.starts_with('/') {
        return Err(Error::new("invalidData", "request.path"));
    }
    let mut url = Url::parse(&format!("{}{}", base_url.trim_end_matches('/'), path))
        .map_err(|_| Error::new("invalidData", "request.url"))?;
    if !params.is_empty() {
        let mut query = url.query_pairs_mut();
        for (key, value) in params {
            query.append_pair(key, value);
        }
    }
    Ok(url.into())
}

fn decode_response(response: Response) -> Result<Value> {
    if response.body.len() > MAX_RESPONSE_BYTES {
        return Err(Error::new("invalidData", "response.size"));
    }
    match response.status {
        401 => return Err(Error::new("unauthenticated", "response.http")),
        403 => return Err(Error::new("permissionDenied", "response.http")),
        404 => return Err(Error::new("notFound", "response.http")),
        429 => return Err(Error::new("rateLimited", "response.http")),
        status if !(200..300).contains(&status) => {
            return Err(Error::new("sourceUnavailable", "response.http"));
        }
        _ => {}
    }
    if response.body.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&response.body).map_err(|_| Error::new("invalidData", "response.json"))
}

fn unwrap_container(value: Value) -> Value {
    match value {
        Value::Object(mut map) => map.remove("MediaContainer").unwrap_or(Value::Object(map)),
        other => other,
    }
}

pub fn records<'a>(container: &'a Value, key: &str) -> Vec<&'a Value> {
    match container.get(key) {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(Value::Object(_)) => vec![&container[key]],
        _ => Vec::new(),
    }
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn checked_id(value: &str) -> Result<String> {
    let value = value.trim();
    if valid_id(value) {
        Ok(value.into())
    } else {
        Err(Error::new("invalidData", "request.id"))
    }
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && !value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

fn checked_resource_path(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 2048
        || !value.starts_with('/')
        || value.starts_with("//")
        || value.contains('\\')
        || value.contains('?')
        || value.contains('#')
        || value.chars().any(char::is_control)
        || value.split('/').any(|segment| segment == "..")
    {
        return Err(Error::new("invalidData", "resource.path"));
    }
    Ok(value.into())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 15) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_normalize_server_address_and_hide_account_identity() {
        let credentials = Credentials::new(
            "  HTTP://nas.local:32400/web/index.html?ignored=1#fragment ",
            "token-1",
        )
        .unwrap();
        assert_eq!(credentials.url, "http://nas.local:32400");
        let credentials = credentials
            .with_server("machine-1", "listener", "Living Room", "2", "Music")
            .unwrap();
        assert_eq!(credentials.display_name(), "listener @ Living Room");
        assert_eq!(credentials.account_id().len(), 64);
        assert!(!credentials.account_id().contains("listener"));
        assert!(credentials.client_identifier().starts_with("nons-plex-"));
        assert_eq!(credentials.client_identifier().len(), 34);
    }

    #[test]
    fn rejects_userinfo_non_http_addresses_and_whitespace_tokens() {
        assert!(Credentials::new("file:///tmp/music", "token").is_err());
        assert!(Credentials::new("http://user:pass@nas/music", "token").is_err());
        assert!(Credentials::new("http://nas.local:32400", "bad token").is_err());
    }

    #[test]
    fn resource_paths_reject_redirects_and_parent_segments() {
        assert!(checked_resource_path("/library/parts/1/file.flac").is_ok());
        for invalid in [
            "https://evil.example/file",
            "//evil.example/file",
            "/a/../b",
            "/a?x=1",
        ] {
            assert!(checked_resource_path(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn response_statuses_map_to_stable_error_codes() {
        let response = |status| Response {
            status,
            body: Vec::new(),
            url: String::new(),
        };
        assert_eq!(
            decode_response(response(401)).unwrap_err().code,
            "unauthenticated"
        );
        assert_eq!(
            decode_response(response(403)).unwrap_err().code,
            "permissionDenied"
        );
        assert_eq!(decode_response(response(404)).unwrap_err().code, "notFound");
        assert_eq!(
            decode_response(response(429)).unwrap_err().code,
            "rateLimited"
        );
        assert_eq!(decode_response(response(204)).unwrap(), Value::Null);
    }
}
