use crate::client::{ping, records, valid_id, Client, Credentials};
use crate::{Error, Host, Result, SOURCE};
use serde_json::{json, Value};

const FORM_KEY: &str = "plex";

pub fn call(host: &impl Host, request: &Value) -> Result<Value> {
    match request["operation"].as_str() {
        Some("begin") => Ok(form()),
        Some("submit") => submit(host, request),
        Some("poll") => Err(Error::new("unsupported", "connection.poll")),
        _ => Err(Error::new("invalidData", "connection.operation")),
    }
}

pub fn account(host: &impl Host, request: &Value) -> Result<Value> {
    match request["operation"].as_str() {
        Some("profile") => match Credentials::load(host) {
            Ok(credentials) => Ok(json!({
                "type":"profile",
                "data":account_record(&credentials)
            })),
            Err(error) if error.code == "unauthenticated" => Ok(json!({
                "type":"profile",
                "data":null
            })),
            Err(error) => Err(error),
        },
        _ => Err(Error::new("unsupported", "account.operation")),
    }
}

fn form() -> Value {
    json!({
        "type":"form",
        "data":{
            "key":FORM_KEY,
            "title":"连接 Plex 服务器",
            "description":"填写 Plex 服务器地址和 X-Plex-Token。可在 Plex 网页端任一媒体条目的“获取信息 → 查看 XML”地址中取得令牌。",
            "submitLabel":"连接",
            "fields":[
                {
                    "id":"serverUrl",
                    "label":"服务器地址",
                    "kind":"url",
                    "required":true,
                    "placeholder":"http://127.0.0.1:32400",
                    "options":[]
                },
                {
                    "id":"token",
                    "label":"X-Plex-Token",
                    "kind":"password",
                    "required":true,
                    "placeholder":"",
                    "options":[]
                },
                {
                    "id":"library",
                    "label":"音乐库（可选）",
                    "kind":"text",
                    "required":false,
                    "placeholder":"留空使用第一个音乐库，可填名称或 ID",
                    "options":[]
                }
            ]
        }
    })
}

fn progress(code: i64, message: &str) -> Value {
    json!({
        "type":"progress",
        "data":{"code":code,"message":message}
    })
}

fn submit(host: &impl Host, request: &Value) -> Result<Value> {
    if request["key"].as_str() != Some(FORM_KEY) {
        return Err(Error::new("staleContext", "connection.key"));
    }
    let values = request["values"]
        .as_object()
        .ok_or_else(|| Error::new("invalidData", "connection.values"))?;
    let text = |name: &str| {
        values
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    let credentials = match Credentials::new(text("serverUrl"), text("token")) {
        Ok(credentials) => credentials,
        Err(error) => {
            host.diagnostic(&error.stage, &error.class, &error.code);
            return Ok(progress(801, "服务器地址或访问令牌无效，请检查后重试。"));
        }
    };
    let (root, sections) = match ping(host, &credentials) {
        Ok(value) => value,
        Err(error) => {
            host.diagnostic(&error.stage, &error.class, &error.code);
            let message = if error.code == "unauthenticated" {
                "X-Plex-Token 无效或已过期，请重新获取。"
            } else {
                "无法连接 Plex 服务器，请检查服务器地址和网络。"
            };
            return Ok(progress(801, message));
        }
    };
    let machine_id = root["machineIdentifier"]
        .as_str()
        .map(str::trim)
        .filter(|value| valid_id(value))
        .ok_or_else(|| Error::new("invalidData", "plex.identity"))?;
    let friendly_name = root["friendlyName"].as_str().unwrap_or_default();
    let username = root["myPlexUsername"].as_str().unwrap_or_default();
    let (library_id, library_title) = match select_library(&sections, text("library")) {
        Ok(library) => library,
        Err(message) => return Ok(progress(801, message)),
    };
    let credentials = credentials.with_server(
        machine_id,
        username,
        friendly_name,
        &library_id,
        &library_title,
    )?;
    if let Err(error) = Client::new(host, &credentials).library_items(
        &credentials.library_id,
        "10",
        &[
            ("X-Plex-Container-Start", "0".into()),
            ("X-Plex-Container-Size", "1".into()),
        ],
    ) {
        host.diagnostic(&error.stage, &error.class, &error.code);
        return Ok(progress(801, "无法访问所选 Plex 音乐库。"));
    }
    host.credential_publish(
        &account_record(&credentials).to_string(),
        &credentials.encode()?,
    )?;
    Ok(progress(803, "连接成功"))
}

fn select_library(
    sections: &Value,
    wanted: &str,
) -> std::result::Result<(String, String), &'static str> {
    let music = records(sections, "Directory")
        .into_iter()
        .filter(|entry| entry["type"].as_str() == Some("artist"))
        .filter_map(|entry| {
            let id = entry["key"].as_str()?.trim();
            if !valid_id(id) {
                return None;
            }
            let title = entry["title"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned();
            Some((id.to_owned(), title))
        })
        .collect::<Vec<_>>();
    if music.is_empty() {
        return Err("该 Plex 服务器上没有可用的音乐库。");
    }
    if wanted.is_empty() {
        return Ok(music[0].clone());
    }
    music
        .into_iter()
        .find(|(id, title)| id == wanted || title.eq_ignore_ascii_case(wanted))
        .ok_or("未找到指定的 Plex 音乐库，请填写音乐库名称或 ID。")
}

pub(crate) fn account_record(credentials: &Credentials) -> Value {
    json!({
        "reference":{
            "source":SOURCE,
            "id":credentials.account_id()
        },
        "displayName":credentials.display_name(),
        "avatar":{
            "original":"",
            "small":"",
            "normal":"",
            "large":"",
            "exlarge":""
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::MockHost;

    fn plex_host() -> MockHost {
        MockHost::new()
            .respond(
                "/",
                json!({
                    "MediaContainer":{
                        "machineIdentifier":"machine-1",
                        "friendlyName":"Living Room",
                        "myPlexUsername":"listener",
                        "version":"1.41.4"
                    }
                }),
            )
            .respond(
                "/library/sections",
                json!({
                    "MediaContainer":{
                        "Directory":[
                            {"key":"1","type":"movie","title":"Movies"},
                            {"key":"2","type":"artist","title":"Music"},
                            {"key":"3","type":"artist","title":"Podcasts"}
                        ]
                    }
                }),
            )
            .respond(
                "/library/sections/3/all",
                json!({"MediaContainer":{"size":0,"totalSize":0,"Metadata":[]}}),
            )
    }

    fn submit(host: &MockHost, library: &str) -> Value {
        call(
            host,
            &json!({
                "operation":"submit",
                "key":"plex",
                "values":{
                    "serverUrl":"http://nas.local:32400/web",
                    "token":"token-1",
                    "library":library
                }
            }),
        )
        .unwrap()
    }

    #[test]
    fn connection_form_collects_server_token_and_optional_library() {
        let host = MockHost::new();
        let begin = call(&host, &json!({"operation":"begin","method":"token"})).unwrap();
        assert_eq!(begin["type"], "form");
        assert_eq!(begin["data"]["fields"].as_array().unwrap().len(), 3);
        let typed: nons_music_adapter_sdk::connection::ConnectionPresentation =
            serde_json::from_value(begin).unwrap();
        typed.validate().unwrap();
    }

    #[test]
    fn connection_selects_library_and_publishes_only_after_server_probe() {
        let host = plex_host();
        let result = submit(&host, "podcasts");
        let typed: nons_music_adapter_sdk::connection::ConnectionPresentation =
            serde_json::from_value(result.clone()).unwrap();
        typed.validate().unwrap();
        assert_eq!(result["data"]["code"], 803);
        let published = host.published.borrow();
        let (metadata, credential) = published.as_ref().unwrap();
        let metadata: Value = serde_json::from_str(metadata).unwrap();
        assert_eq!(metadata["reference"]["source"], SOURCE);
        assert_eq!(metadata["displayName"], "listener @ Living Room");
        let credentials: Credentials = serde_json::from_slice(credential).unwrap();
        assert_eq!(credentials.url, "http://nas.local:32400");
        assert_eq!(credentials.library_id, "3");
        assert_eq!(credentials.library_title, "Podcasts");
        let urls = host.urls.borrow();
        assert_eq!(urls.len(), 3);
        assert!(urls[0].ends_with(":32400/"));
        assert!(urls[1].ends_with("/library/sections"));
        assert!(urls[2].contains("/library/sections/3/all?type=10"));
        assert!(urls.iter().all(|url| !url.contains("token-1")));
        let headers = host.headers.borrow();
        assert!(headers[0]
            .iter()
            .any(|(name, value)| name == "X-Plex-Token" && value == "token-1"));
    }

    #[test]
    fn connection_rejects_missing_music_library_without_publishing() {
        let host = MockHost::new()
            .respond("/", json!({"MediaContainer":{"machineIdentifier":"machine-1","friendlyName":"Plex"}}))
            .respond(
                "/library/sections",
                json!({"MediaContainer":{"Directory":[{"key":"1","type":"movie","title":"Movies"}]}}),
            );
        let result = submit(&host, "");
        assert_eq!(result["data"]["code"], 801);
        assert_eq!(
            result["data"]["message"],
            "该 Plex 服务器上没有可用的音乐库。"
        );
        assert!(host.published.borrow().is_none());
    }
}
