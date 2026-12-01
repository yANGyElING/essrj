//! JSON-RPC 2.0 as a language server speaks it over stdio: every message is a
//! `Content-Length` header block followed by exactly that many bytes of JSON.
//!
//! Nothing here touches a process or a thread, so the framing — the part a
//! pipe hands over in arbitrary pieces — can be tested byte by byte.

use serde_json::{Value, json};

/// The id tty7 gives its own requests. A server's requests to us may carry a
/// string id instead; those are echoed back as the raw [`Value`].
pub(crate) type RequestId = i64;

/// Frames one message for the wire.
pub(crate) fn encode(message: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(message).unwrap_or_default();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    out
}

pub(crate) fn request(id: RequestId, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub(crate) fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

pub(crate) fn response(id: Value, result: Result<Value, ResponseError>) -> Value {
    match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(e) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": e.code, "message": e.message },
        }),
    }
}

/// The `error` member of a response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResponseError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

impl ResponseError {
    pub(crate) const METHOD_NOT_FOUND: i64 = -32601;

    pub(crate) fn method_not_found(method: &str) -> Self {
        Self {
            code: Self::METHOD_NOT_FOUND,
            message: format!("tty7 does not handle {method}"),
        }
    }
}

impl std::fmt::Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for ResponseError {}

/// One message from the server, sorted by what it asks of us.
#[derive(Debug, PartialEq)]
pub(crate) enum Incoming {
    /// The answer to one of our requests.
    Response {
        id: RequestId,
        result: Result<Value, ResponseError>,
    },
    /// The server asking us something; it waits for a [`response`].
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Sorts a decoded body. `None` for anything that is not a message this
/// client can act on — a response to an id it never sent, a batch, garbage.
pub(crate) fn classify(body: &[u8]) -> Option<Incoming> {
    let mut value: Value = serde_json::from_slice(body).ok()?;
    let obj = value.as_object_mut()?;
    let method = obj.get("method").and_then(Value::as_str).map(str::to_owned);
    let params = obj.remove("params").unwrap_or(Value::Null);
    match (method, obj.remove("id")) {
        (Some(method), Some(id)) if !id.is_null() => Some(Incoming::Request { id, method, params }),
        (Some(method), _) => Some(Incoming::Notification { method, params }),
        (None, Some(id)) => {
            let id = id.as_i64()?;
            let result = match obj.remove("error") {
                Some(Value::Object(err)) => Err(ResponseError {
                    code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                }),
                _ => Ok(obj.remove("result").unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        (None, None) => None,
    }
}

// Header limit includes CRLFCRLF. Never reserve the declared body length:
// even an accepted frame may arrive one byte at a time or never finish.
const MAX_HEADER: usize = 8 * 1024;
const MAX_BODY: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct FrameReader {
    buf: Vec<u8>,
    body_len: Option<usize>,
}

impl FrameReader {
    /// Consume at most one frame from the caller's fixed-size pipe chunk.
    /// An invalid frame is terminal: there is no reliable resynchronization.
    pub(crate) fn next_frame(
        &mut self,
        input: &mut &[u8],
    ) -> Result<Option<Vec<u8>>, &'static str> {
        loop {
            if let Some(length) = self.body_len {
                let remaining = length
                    .checked_sub(self.buf.len())
                    .ok_or("invalid body length")?;
                let (part, rest) = input.split_at(remaining.min(input.len()));
                self.buf.extend_from_slice(part);
                *input = rest;
                if self.buf.len() != length {
                    return Ok(None);
                }
                self.body_len = None;
                return Ok(Some(std::mem::take(&mut self.buf)));
            }
            let Some((&byte, rest)) = input.split_first() else {
                return Ok(None);
            };
            self.buf.push(byte);
            *input = rest;
            if !self.buf.ends_with(b"\r\n\r\n") {
                if self.buf.len() >= MAX_HEADER {
                    return Err("header too long");
                }
                continue;
            }
            let header = std::str::from_utf8(&self.buf).map_err(|_| "invalid header")?;
            for line in header.lines() {
                let Some((name, value)) = line.split_once(':') else {
                    continue;
                };
                if name.trim().eq_ignore_ascii_case("content-length") {
                    let length = value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| "invalid length")?;
                    if length > MAX_BODY || self.body_len.replace(length).is_some() {
                        return Err("invalid body length");
                    }
                }
            }
            self.buf.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_round_trips_through_the_framing() {
        let msg = request(7, "textDocument/hover", json!({ "x": "é🎉" }));
        let bytes = encode(&msg);
        let mut reader = FrameReader::default();
        let mut input = bytes.as_slice();
        let body = reader
            .next_frame(&mut input)
            .unwrap()
            .expect("a whole frame");
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), msg);
        assert!(reader.next_frame(&mut input).unwrap().is_none());
    }

    #[test]
    fn the_length_counts_bytes_not_characters() {
        let bytes = encode(&json!("é🎉"));
        let text = String::from_utf8(bytes).unwrap();
        // `"é🎉"` is 2 quotes + 2 + 4 bytes.
        assert!(text.starts_with("Content-Length: 8\r\n\r\n"), "{text:?}");
    }

    #[test]
    fn frames_split_at_every_byte_still_come_out_whole() {
        let a = notification("a", json!({ "n": 1 }));
        let b = notification("b", json!({ "text": "π".repeat(50) }));
        let mut stream = encode(&a);
        stream.extend(encode(&b));
        let mut reader = FrameReader::default();
        let mut got = Vec::new();
        for byte in &stream {
            let mut input = std::slice::from_ref(byte);
            while let Some(body) = reader.next_frame(&mut input).unwrap() {
                got.push(serde_json::from_slice::<Value>(&body).unwrap());
            }
        }
        assert_eq!(got, vec![a, b]);
    }

    #[test]
    fn two_frames_in_one_read_both_come_out() {
        let mut stream = encode(&json!(1));
        stream.extend(encode(&json!(2)));
        let mut reader = FrameReader::default();
        let mut input = stream.as_slice();
        assert_eq!(
            reader.next_frame(&mut input).unwrap().as_deref(),
            Some(&b"1"[..])
        );
        assert_eq!(
            reader.next_frame(&mut input).unwrap().as_deref(),
            Some(&b"2"[..])
        );
        assert_eq!(reader.next_frame(&mut input).unwrap(), None);
    }

    #[test]
    fn extra_headers_and_odd_case_are_accepted() {
        let body = br#"{"jsonrpc":"2.0","method":"x"}"#;
        let mut stream = format!(
            "content-type: application/vscode-jsonrpc; charset=utf-8\r\nCONTENT-LENGTH:{}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        stream.extend_from_slice(body);
        let mut reader = FrameReader::default();
        let mut input = stream.as_slice();
        assert_eq!(
            reader.next_frame(&mut input).unwrap().as_deref(),
            Some(&body[..])
        );
    }

    #[test]
    fn a_header_without_a_length_is_skipped() {
        let mut stream = b"X-Nothing: 1\r\n\r\n".to_vec();
        stream.extend(encode(&json!(3)));
        let mut reader = FrameReader::default();
        let mut input = stream.as_slice();
        assert_eq!(
            reader.next_frame(&mut input).unwrap().as_deref(),
            Some(&b"3"[..])
        );
    }

    #[test]
    fn framing_limits_stop_before_body_bytes_are_consumed() {
        for size in [MAX_BODY + 1, usize::MAX] {
            let msg = format!("Content-Length: {size}\r\n\r\nX");
            let mut input = msg.as_bytes();
            assert!(FrameReader::default().next_frame(&mut input).is_err());
            assert_eq!(input, b"X");
        }
        let mut reader = FrameReader::default();
        assert!(
            reader
                .next_frame(&mut format!("Content-Length: {}0\r\n\r\n", usize::MAX).as_bytes())
                .is_err()
        );
        for suffix in [b"".as_slice(), b"\r\n\r\n"] {
            let mut msg = vec![b'x'; MAX_HEADER + 1];
            msg.extend(suffix);
            assert!(
                FrameReader::default()
                    .next_frame(&mut msg.as_slice())
                    .is_err()
            );
        }
        let mut reader = FrameReader::default();
        assert_eq!(
            reader.next_frame(&mut format!("Content-Length: {MAX_BODY}\r\n\r\n").as_bytes()),
            Ok(None)
        );
        assert!(reader.buf.capacity() < MAX_BODY);
    }

    #[test]
    fn messages_are_sorted_by_what_they_ask() {
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":3,"result":{"a":1}}"#),
            Some(Incoming::Response {
                id: 3,
                result: Ok(json!({ "a": 1 }))
            })
        );
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":4,"error":{"code":-32601,"message":"nope"}}"#),
            Some(Incoming::Response {
                id: 4,
                result: Err(ResponseError {
                    code: -32601,
                    message: "nope".into()
                })
            })
        );
        assert_eq!(
            classify(
                br#"{"jsonrpc":"2.0","id":"abc","method":"workspace/configuration","params":{}}"#
            ),
            Some(Incoming::Request {
                id: json!("abc"),
                method: "workspace/configuration".into(),
                params: json!({})
            })
        );
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics"}"#),
            Some(Incoming::Notification {
                method: "textDocument/publishDiagnostics".into(),
                params: Value::Null
            })
        );
        // A `null` result is still a result.
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":5,"result":null}"#),
            Some(Incoming::Response {
                id: 5,
                result: Ok(Value::Null)
            })
        );
        assert_eq!(classify(b"not json"), None);
        assert_eq!(classify(br#"{"id":"x","result":1}"#), None);
    }
}
