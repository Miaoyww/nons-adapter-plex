//! Plex guest adapter. Network and credential storage belong to the Host.
pub mod catalog;
pub mod client;
pub mod connection;

#[cfg(target_arch = "wasm32")]
mod component;

use serde_json::{json, Value};

pub const SOURCE: &str = "plex";
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug)]
pub struct Error {
    pub code: String,
    pub stage: String,
    pub class: String,
    pub retry_after_ms: Option<u64>,
}

impl Error {
    pub fn new(code: &str, stage: &str) -> Self {
        Self {
            code: code.into(),
            stage: stage.into(),
            class: "protocol".into(),
            retry_after_ms: None,
        }
    }

    pub fn with_class(mut self, class: &str) -> Self {
        self.class = class.into();
        self
    }

    pub fn host(code: &str, stage: &str) -> Self {
        Self::new(
            match code {
                "cancelled" => "cancelled",
                "timeout" | "deadlineExceeded" => "deadlineExceeded",
                "staleContext" => "staleContext",
                "permissionDenied" => "permissionDenied",
                "unauthenticated" => "unauthenticated",
                "rateLimited" => "rateLimited",
                "invalidData" => "invalidData",
                "network" => "network",
                _ => "sourceUnavailable",
            },
            stage,
        )
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub url: String,
}

pub trait Host {
    fn http(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        follow_redirects: bool,
        timeout_ms: u32,
    ) -> Result<Response>;
    fn random(&self, len: usize) -> Result<Vec<u8>>;
    fn credential_read(&self) -> Result<Vec<u8>>;
    fn credential_publish(&self, metadata: &str, data: &[u8]) -> Result<()>;
    fn diagnostic(&self, stage: &str, class: &str, code: &str);
}

#[derive(Default)]
pub struct Adapter;

impl Adapter {
    pub fn call(&self, host: &impl Host, method: &str, args: &str) -> String {
        let result = self
            .dispatch(host, method, args)
            .map(|value| json!({"status":"ok","data":value}).to_string());
        match result {
            Ok(value) => value,
            Err(error) => json!({
                "status":"error",
                "data":{"code":error.code,"retryAfterMs":error.retry_after_ms}
            })
            .to_string(),
        }
    }

    fn dispatch(&self, host: &impl Host, method: &str, args: &str) -> Result<Value> {
        if method == "music.descriptor" {
            let manifest: Value = serde_json::from_str(include_str!("../manifest.json"))
                .map_err(|_| Error::new("invalidData", "descriptor.json"))?;
            return Ok(manifest["descriptor"].clone());
        }
        if method == "runtime:event" {
            return Ok(Value::Null);
        }
        let input: Value = serde_json::from_str(args)
            .map_err(|_| Error::new("invalidData", "transport.args-json"))?;
        if input["session"]["source"] != SOURCE {
            return Err(Error::new("permissionDenied", "transport.source"));
        }
        let request = &input["request"];
        match method {
            "music.prepare-login" => Ok(Value::Null),
            "music.connection" => connection::call(host, request),
            "music.account" => connection::account(host, request),
            "music.read-track" => catalog::read_track(host, request),
            "music.resolve-cover" => catalog::resolve_cover(host, request),
            "music.business" => catalog::business(host, request),
            "music.resolve-playback" => catalog::resolve_playback(host, request),
            "music.report-playback" => catalog::report_playback(host, request),
            _ => Err(Error::new("unsupported", "transport.method")),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    pub(crate) struct MockHost {
        responses: RefCell<Vec<(String, Option<String>, Value)>>,
        pub credential: RefCell<Vec<u8>>,
        pub published: RefCell<Option<(String, Vec<u8>)>>,
        pub urls: RefCell<Vec<String>>,
        pub headers: RefCell<Vec<Vec<(String, String)>>>,
        pub methods: RefCell<Vec<String>>,
        pub bodies: RefCell<Vec<Vec<u8>>>,
    }

    impl MockHost {
        pub(crate) fn new() -> Self {
            Self {
                responses: RefCell::new(Vec::new()),
                credential: RefCell::new(Vec::new()),
                published: RefCell::new(None),
                urls: RefCell::new(Vec::new()),
                headers: RefCell::new(Vec::new()),
                methods: RefCell::new(Vec::new()),
                bodies: RefCell::new(Vec::new()),
            }
        }

        pub(crate) fn respond(self, path: &str, value: Value) -> Self {
            self.responses.borrow_mut().push((path.into(), None, value));
            self
        }

        pub(crate) fn respond_query(self, path: &str, query: &str, value: Value) -> Self {
            self.responses
                .borrow_mut()
                .push((path.into(), Some(query.into()), value));
            self
        }
    }

    impl Host for MockHost {
        fn http(
            &self,
            method: &str,
            url: &str,
            headers: Vec<(String, String)>,
            body: Vec<u8>,
            _: bool,
            _: u32,
        ) -> Result<Response> {
            self.urls.borrow_mut().push(url.into());
            self.headers.borrow_mut().push(headers);
            self.methods.borrow_mut().push(method.into());
            self.bodies.borrow_mut().push(body);
            let parsed = url::Url::parse(url).map_err(|_| Error::new("invalidData", "url"))?;
            let path = parsed.path().to_owned();
            let query = parsed.query().unwrap_or_default().to_owned();
            let responses = self.responses.borrow();
            let value = responses
                .iter()
                .find(|(candidate, needle, _)| {
                    *candidate == path
                        && needle.as_ref().is_some_and(|needle| query.contains(needle))
                })
                .or_else(|| {
                    responses
                        .iter()
                        .find(|(candidate, needle, _)| *candidate == path && needle.is_none())
                })
                .map(|(_, _, value)| value.clone())
                .unwrap_or_else(|| json!({}));
            Ok(Response {
                status: 200,
                body: value.to_string().into_bytes(),
                url: url.into(),
            })
        }

        fn random(&self, len: usize) -> Result<Vec<u8>> {
            Ok((0..len).map(|index| index as u8).collect())
        }

        fn credential_read(&self) -> Result<Vec<u8>> {
            Ok(self.credential.borrow().clone())
        }

        fn credential_publish(&self, metadata: &str, data: &[u8]) -> Result<()> {
            *self.published.borrow_mut() = Some((metadata.into(), data.to_vec()));
            Ok(())
        }

        fn diagnostic(&self, _: &str, _: &str, _: &str) {}
    }

    #[test]
    fn manifest_descriptor_matches_the_host_contract() {
        let manifest: Value = serde_json::from_str(include_str!("../manifest.json")).unwrap();
        let descriptor: nons_music_adapter_sdk::adapter::SourceDescriptor =
            serde_json::from_value(manifest["descriptor"].clone()).unwrap();
        descriptor.validate().unwrap();
        assert_eq!(descriptor.source.as_str(), SOURCE);
    }

    #[test]
    fn runtime_event_tick_is_accepted_without_session_envelope() {
        let host = MockHost::new();
        let reply: Value =
            serde_json::from_str(&Adapter.call(&host, "runtime:event", r#"{"kind":"tick"}"#))
                .unwrap();
        assert_eq!(reply["status"], "ok");
    }

    #[test]
    fn other_source_sessions_are_rejected() {
        let host = MockHost::new();
        let reply: Value = serde_json::from_str(&Adapter.call(
            &host,
            "music.read-track",
            r#"{"session":{"source":"subsonic"},"request":{}}"#,
        ))
        .unwrap();
        assert_eq!(reply["status"], "error");
        assert_eq!(reply["data"]["code"], "permissionDenied");
    }
}
