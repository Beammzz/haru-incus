//! JSON text-frame messages exchanged over the agent link.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Sent by the agent right after connecting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub agent_version: String,
    pub protocol_version: u32,
    pub hostname: String,
    pub arch: String,
    pub os: String,
    pub kernel: String,
    pub incus_version: String,
    pub system: Option<String>,
    pub booted_kernel: Option<String>,
    #[serde(default)]
    pub current_kernel: Option<String>,
    #[serde(default)]
    pub update_enabled: bool,
    #[serde(default)]
    pub allow_reboot: bool,
    #[serde(default)]
    pub reboot_note: Option<String>,
    #[serde(default)]
    pub is_hub_host: bool,
    /// Streams, files and logs of instances take a `project`.
    #[serde(default)]
    pub projects: bool,
}

/// Error carried in a failed `res`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

/// Agent to hub.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMsg {
    Hello(Hello),
    Res {
        id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<RpcError>,
    },
    Event {
        data: Value,
    },
    Stats {
        data: Value,
    },
    /// The program of a stream runs; its data follows.
    StreamOpened {
        stream_id: u32,
    },
    /// The stream ended, after its last data.
    StreamClose {
        stream_id: u32,
        /// The program's exit code, if there is one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<RpcError>,
    },
}

/// Hub to agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HubMsg {
    Req {
        id: u64,
        op: String,
        args: Value,
    },
    /// `args` by `kind`: `{instance, command, cols, rows}` for `incus.exec`,
    /// `{instance, cols, rows, force}` for `incus.console`, `{cols, rows}` for
    /// `host.shell`.
    StreamOpen {
        stream_id: u32,
        kind: String,
        args: Value,
    },
    StreamResize {
        stream_id: u32,
        cols: u16,
        rows: u16,
    },
    /// `bytes` more of the stream's output were taken.
    StreamAck {
        stream_id: u32,
        bytes: u32,
    },
    StreamClose {
        stream_id: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hello() -> Hello {
        Hello {
            agent_version: "0.1.0".into(),
            protocol_version: 1,
            hostname: "host-a".into(),
            arch: "aarch64".into(),
            os: "NixOS".into(),
            kernel: "7.3.8".into(),
            incus_version: "7.0".into(),
            system: Some("/nix/store/abc-system".into()),
            booted_kernel: None,
            current_kernel: None,
            update_enabled: false,
            allow_reboot: false,
            reboot_note: None,
            is_hub_host: false,
            projects: false,
        }
    }

    #[test]
    fn hello_json_roundtrip() {
        let msg = AgentMsg::Hello(hello());
        let text = serde_json::to_string(&msg).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["type"], "hello");
        assert_eq!(v["protocol_version"], 1);
        assert_eq!(serde_json::from_str::<AgentMsg>(&text).unwrap(), msg);
    }

    #[test]
    fn hello_optional_fields_null_out_and_default_when_absent() {
        let mut h = hello();
        h.system = None;
        let v = serde_json::to_value(AgentMsg::Hello(h.clone())).unwrap();
        assert_eq!(v["system"], Value::Null);
        assert_eq!(v["booted_kernel"], Value::Null);

        let text = r#"{"type":"hello","agent_version":"0.1.0","protocol_version":1,
            "hostname":"host-a","arch":"aarch64","os":"NixOS","kernel":"7.3.8",
            "incus_version":"7.0"}"#;
        assert_eq!(
            serde_json::from_str::<AgentMsg>(text).unwrap(),
            AgentMsg::Hello(h)
        );
    }

    #[test]
    fn v2_hello_without_update_fields_deserializes_with_defaults() {
        let text = r#"{"type":"hello","agent_version":"0.2.0","protocol_version":2,
            "hostname":"phone-1","arch":"aarch64","os":"NixOS","kernel":"6.12.0",
            "incus_version":"6.20","system":"/nix/store/old-system","booted_kernel":"/nix/store/k"}"#;
        let AgentMsg::Hello(h) = serde_json::from_str::<AgentMsg>(text).unwrap() else {
            panic!("expected hello");
        };
        assert_eq!(h.protocol_version, 2);
        assert_eq!(h.current_kernel, None);
        assert!(!h.update_enabled);
        assert!(!h.allow_reboot);
        assert_eq!(h.reboot_note, None);
        assert!(!h.is_hub_host);
        assert!(!h.projects);
    }

    #[test]
    fn req_has_type_tag() {
        let msg = HubMsg::Req {
            id: 7,
            op: "host.info".into(),
            args: json!({}),
        };
        let v: Value = serde_json::to_value(&msg).unwrap();
        assert_eq!(v, json!({"type":"req","id":7,"op":"host.info","args":{}}));
        assert_eq!(serde_json::from_value::<HubMsg>(v).unwrap(), msg);
    }

    #[test]
    fn res_omits_absent_fields_and_parses_without_them() {
        let ok = AgentMsg::Res {
            id: 1,
            ok: true,
            data: Some(json!({"a": 1})),
            error: None,
        };
        let v = serde_json::to_value(&ok).unwrap();
        assert_eq!(v, json!({"type":"res","id":1,"ok":true,"data":{"a":1}}));
        assert_eq!(serde_json::from_value::<AgentMsg>(v).unwrap(), ok);

        let err: AgentMsg = serde_json::from_str(
            r#"{"type":"res","id":2,"ok":false,"error":{"code":"nope","message":"bad"}}"#,
        )
        .unwrap();
        assert_eq!(
            err,
            AgentMsg::Res {
                id: 2,
                ok: false,
                data: None,
                error: Some(RpcError {
                    code: "nope".into(),
                    message: "bad".into()
                }),
            }
        );
    }

    #[test]
    fn stream_messages_use_snake_case_tags() {
        let v = serde_json::to_value(HubMsg::StreamResize {
            stream_id: 3,
            cols: 80,
            rows: 24,
        })
        .unwrap();
        assert_eq!(v["type"], "stream_resize");
        let v = serde_json::to_value(AgentMsg::StreamOpened { stream_id: 3 }).unwrap();
        assert_eq!(v, json!({"type":"stream_opened","stream_id":3}));
        let ack = HubMsg::StreamAck {
            stream_id: 3,
            bytes: 16384,
        };
        let v = serde_json::to_value(&ack).unwrap();
        assert_eq!(v, json!({"type":"stream_ack","stream_id":3,"bytes":16384}));
        assert_eq!(serde_json::from_value::<HubMsg>(v).unwrap(), ack);
    }

    #[test]
    fn stream_close_omits_absent_fields() {
        let close = |code, error| AgentMsg::StreamClose {
            stream_id: 3,
            code,
            error,
        };
        let error = RpcError {
            code: "no_shell".into(),
            message: "none".into(),
        };
        for (msg, json) in [
            (
                close(None, None),
                json!({"type":"stream_close","stream_id":3}),
            ),
            (
                close(Some(-1), None),
                json!({"type":"stream_close","stream_id":3,"code":-1}),
            ),
            (
                close(None, Some(error)),
                json!({"type":"stream_close","stream_id":3,
                    "error":{"code":"no_shell","message":"none"}}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&msg).unwrap(), json);
            assert_eq!(serde_json::from_value::<AgentMsg>(json).unwrap(), msg);
        }
    }
}
