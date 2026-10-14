//! Model catalogue discovery. This never changes the provider or its selected models.

use gpui::http_client::{self, AsyncBody, HttpClient, HttpRequestExt as _, RedirectPolicy};
use reqwest_client::ReqwestClient;
use serde::Deserialize;
use smol::future::FutureExt as _;
use smol::io::AsyncReadExt as _;
use std::collections::HashSet;
use std::fmt;
use std::time::Duration;
use url::Url;

use crate::core::agent_provider::ApiFormat;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PAGES: usize = 20;
const MAX_PAGE_BYTES: usize = 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 4 * 1024 * 1024;
const MAX_MODELS: usize = 10_000;
const MAX_ID_BYTES: usize = 1024;

/// An owned connection snapshot, independent of Config and provider drafts.
/// Callers must bind results to their provider UUID, connection fingerprint and
/// request generation before publishing them. Dropping the future cancels it.
#[derive(Clone)]
pub struct ModelListRequest {
    pub base_url: String,
    pub api_key: String,
    pub format: ApiFormat,
}

impl fmt::Debug for ModelListRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ModelListRequest")
            .field("base_url", &"[redacted]")
            .field("api_key", &"[redacted]")
            .field("format", &self.format)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelListUrlError {
    Invalid,
    UnsupportedScheme,
    Credentials,
    QueryOrFragment,
    InvalidPath,
    InferencePath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelListError {
    InvalidUrl(ModelListUrlError),
    InvalidApiKey,
    ClientUnavailable,
    Network,
    Timeout,
    Unauthorized,
    Forbidden,
    UnsupportedEndpoint,
    RateLimited,
    Redirect,
    HttpStatus(u16),
    InvalidResponse,
    InvalidPagination,
    ResponseTooLarge,
    TooManyModels,
    TooManyPages,
}

impl fmt::Display for ModelListError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(reason) => formatter.write_str(match reason {
                ModelListUrlError::Invalid => "model list requires an absolute HTTP(S) base URL",
                ModelListUrlError::UnsupportedScheme => "base URL must use HTTP or HTTPS",
                ModelListUrlError::Credentials => "base URL must not contain credentials",
                ModelListUrlError::QueryOrFragment => {
                    "base URL must not contain a query or fragment"
                }
                ModelListUrlError::InvalidPath => "base URL contains an invalid path",
                ModelListUrlError::InferencePath => "use an API base URL, not a request endpoint",
            }),
            Self::InvalidApiKey => {
                formatter.write_str("API key is empty or invalid for an HTTP header")
            }
            Self::ClientUnavailable => formatter.write_str("could not initialize the HTTP client"),
            Self::Network => formatter.write_str("model list connection or transfer failed"),
            Self::Timeout => formatter.write_str("model list request timed out"),
            Self::Unauthorized => formatter.write_str("model list authentication failed (401)"),
            Self::Forbidden => formatter.write_str("model list access was denied (403)"),
            Self::UnsupportedEndpoint => {
                formatter.write_str("model list endpoint is not supported (404 or 405)")
            }
            Self::RateLimited => formatter.write_str("model list rate limit exceeded (429)"),
            Self::Redirect => formatter.write_str("model list redirects are not allowed"),
            Self::HttpStatus(status) => {
                write!(formatter, "model list request failed (HTTP {status})")
            }
            Self::InvalidResponse => {
                formatter.write_str("model list response is not a valid catalogue")
            }
            Self::InvalidPagination => {
                formatter.write_str("model list pagination is invalid or repeats a cursor")
            }
            Self::ResponseTooLarge => {
                formatter.write_str("model list response exceeds the size limit")
            }
            Self::TooManyModels => formatter.write_str("model list exceeds the model count limit"),
            Self::TooManyPages => formatter.write_str("model list exceeds the page count limit"),
        }
    }
}

impl std::error::Error for ModelListError {}

/// Derive the catalogue endpoint without changing the inference base. Arbitrary
/// gateway prefixes and local HTTP are supported; endpoint URLs are not bases.
pub fn models_url(base_url: &str, format: ApiFormat) -> Result<Url, ModelListError> {
    use ModelListUrlError as Reason;
    let invalid = |reason| ModelListError::InvalidUrl(reason);
    let base = base_url.trim();
    if base_url.chars().any(char::is_control)
        || base.is_empty()
        || base.chars().any(char::is_whitespace)
        || base.contains('\\')
    {
        return Err(invalid(Reason::Invalid));
    }
    let mut url = Url::parse(base).map_err(|_| invalid(Reason::Invalid))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid(Reason::UnsupportedScheme));
    }
    // Url::parse repairs missing slashes and removes empty userinfo. Reject the
    // original spelling too, rather than silently accepting either alteration.
    let (_, rest) = base.split_once("://").ok_or(invalid(Reason::Invalid))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || url.host_str().is_none() {
        return Err(invalid(Reason::Invalid));
    }
    if authority.contains('@') || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(Reason::Credentials));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid(Reason::QueryOrFragment));
    }
    // Validate before URL dot-segment normalization can disguise an endpoint.
    let raw_path = rest.strip_prefix(authority).unwrap_or_default();
    for segment in raw_path.split('/') {
        let bytes = segment.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'%'
                && !(bytes.get(index + 1).is_some_and(u8::is_ascii_hexdigit)
                    && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit))
            {
                return Err(invalid(Reason::InvalidPath));
            }
        }
        let decoded = percent_encoding::percent_decode_str(segment)
            .decode_utf8()
            .map_err(|_| invalid(Reason::InvalidPath))?;
        if matches!(decoded.as_ref(), "." | "..")
            || decoded
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | '?' | '#'))
        {
            return Err(invalid(Reason::InvalidPath));
        }
        if matches!(
            decoded.to_ascii_lowercase().as_str(),
            "chat"
                | "completions"
                | "responses"
                | "messages"
                | "embeddings"
                | "audio"
                | "images"
                | "models"
        ) {
            return Err(invalid(Reason::InferencePath));
        }
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    let needs_version = matches!(format, ApiFormat::AnthropicMessages) && !path.ends_with("/v1");
    let mut segments = url
        .path_segments_mut()
        .map_err(|_| invalid(Reason::InvalidPath))?;
    segments.pop_if_empty();
    if needs_version {
        segments.push("v1");
    }
    segments.push("models");
    drop(segments);
    Ok(url)
}

/// Fetch candidates only. `Ok(vec![])` is a successful empty catalogue, never a
/// fallback to configured models. Errors contain no URLs, keys or response text.
/// Uses the same self-managed reqwest_client runtime as the application updater.
pub async fn fetch_models(request: ModelListRequest) -> Result<Vec<String>, ModelListError> {
    let client = ReqwestClient::user_agent(concat!("tty7/", env!("CARGO_PKG_VERSION")))
        .map_err(|_| ModelListError::ClientUnavailable)?;
    fetch_with_timeout(&client, &request, TIMEOUT).await
}

async fn fetch_with_timeout(
    client: &dyn HttpClient,
    request: &ModelListRequest,
    timeout: Duration,
) -> Result<Vec<String>, ModelListError> {
    fetch_pages(client, request)
        .or(async {
            smol::Timer::after(timeout).await;
            Err(ModelListError::Timeout)
        })
        .await
}

async fn fetch_pages(
    client: &dyn HttpClient,
    request: &ModelListRequest,
) -> Result<Vec<String>, ModelListError> {
    let base = models_url(&request.base_url, request.format)?;
    let key = request.api_key.trim();
    if key.is_empty() || request.api_key.chars().any(char::is_control) {
        return Err(ModelListError::InvalidApiKey);
    }
    let anthropic = matches!(request.format, ApiFormat::AnthropicMessages);
    let mut auth = http_client::http::HeaderValue::from_str(&if anthropic {
        key.to_owned()
    } else {
        format!("Bearer {key}")
    })
    .map_err(|_| ModelListError::InvalidApiKey)?;
    auth.set_sensitive(true);

    let mut models = Vec::new();
    let mut seen_models = HashSet::new();
    let mut seen_cursors = HashSet::new();
    let mut cursor: Option<String> = None;
    let mut total_bytes = 0;
    let mut total_models = 0;
    for _ in 0..MAX_PAGES {
        let mut url = base.clone();
        if let Some(cursor) = &cursor {
            url.query_pairs_mut().append_pair("after_id", cursor);
        }
        let mut builder = http_client::Request::get(url.as_str())
            .header("Accept", "application/json")
            .follow_redirects(RedirectPolicy::NoFollow);
        if anthropic {
            builder = builder
                .header("x-api-key", auth.clone())
                .header("anthropic-version", "2023-06-01");
        } else {
            builder = builder.header("Authorization", auth.clone());
        }
        let outgoing = builder
            .body(AsyncBody::default())
            .map_err(|_| ModelListError::InvalidApiKey)?;
        let mut response = client
            .send(outgoing)
            .await
            .map_err(|_| ModelListError::Network)?;
        check_status(response.status().as_u16())?;
        let limit = MAX_PAGE_BYTES.min(MAX_TOTAL_BYTES - total_bytes);
        if response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .is_some_and(|length| length > limit as u64)
        {
            return Err(ModelListError::ResponseTooLarge);
        }
        let mut body = Vec::new();
        response
            .body_mut()
            .take(limit as u64 + 1)
            .read_to_end(&mut body)
            .await
            .map_err(|_| ModelListError::Network)?;
        if body.len() > limit {
            return Err(ModelListError::ResponseTooLarge);
        }
        total_bytes += body.len();
        let page = parse_page(&body, anthropic)?;
        total_models += page.data.len();
        if total_models > MAX_MODELS {
            return Err(ModelListError::TooManyModels);
        }
        for model in page.data {
            if seen_models.insert(model.id.clone()) {
                models.push(model.id);
            }
        }
        if !anthropic || !page.has_more.unwrap_or(false) {
            return Ok(models);
        }
        let next = page.last_id.ok_or(ModelListError::InvalidPagination)?;
        if !valid_id(&next) || !seen_cursors.insert(next.clone()) {
            return Err(ModelListError::InvalidPagination);
        }
        cursor = Some(next);
    }
    Err(ModelListError::TooManyPages)
}

fn check_status(status: u16) -> Result<(), ModelListError> {
    Err(match status {
        200..=299 => return Ok(()),
        300..=399 => ModelListError::Redirect,
        401 => ModelListError::Unauthorized,
        403 => ModelListError::Forbidden,
        404 | 405 => ModelListError::UnsupportedEndpoint,
        429 => ModelListError::RateLimited,
        _ => ModelListError::HttpStatus(status),
    })
}

#[derive(Deserialize)]
struct ModelPage {
    data: Vec<ModelId>,
    has_more: Option<bool>,
    last_id: Option<String>,
}

#[derive(Deserialize)]
struct ModelId {
    id: String,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id.trim() == id
        && !id.chars().any(char::is_control)
}

fn parse_page(body: &[u8], anthropic: bool) -> Result<ModelPage, ModelListError> {
    let page: ModelPage =
        serde_json::from_slice(body).map_err(|_| ModelListError::InvalidResponse)?;
    if page.data.iter().any(|model| !valid_id(&model.id)) || (anthropic && page.has_more.is_none())
    {
        return Err(ModelListError::InvalidResponse);
    }
    if anthropic && page.has_more == Some(true) && page.data.is_empty() {
        return Err(ModelListError::InvalidPagination);
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Instant;

    fn request(base_url: &str, format: ApiFormat) -> ModelListRequest {
        ModelListRequest {
            base_url: base_url.to_owned(),
            api_key: "fixture-secret".to_owned(),
            format,
        }
    }

    #[test]
    fn catalogue_urls_preserve_gateway_prefixes_and_support_local_http() {
        for (base, format, expected) in [
            (
                "https://api.example/v1/",
                ApiFormat::OpenAiChat,
                "https://api.example/v1/models",
            ),
            (
                "https://api.example/",
                ApiFormat::OpenAiResponses,
                "https://api.example/models",
            ),
            (
                "http://127.0.0.1:3456/prefix/",
                ApiFormat::AnthropicMessages,
                "http://127.0.0.1:3456/prefix/v1/models",
            ),
            (
                "https://api.example/v1///",
                ApiFormat::AnthropicMessages,
                "https://api.example/v1/models",
            ),
            (
                "https://api.example/api/paas/v4",
                ApiFormat::OpenAiChat,
                "https://api.example/api/paas/v4/models",
            ),
            (
                "http://[::1]:3456/v1",
                ApiFormat::OpenAiResponses,
                "http://[::1]:3456/v1/models",
            ),
            (
                "https://api.example/a%20b",
                ApiFormat::OpenAiChat,
                "https://api.example/a%20b/models",
            ),
        ] {
            assert_eq!(models_url(base, format).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn rejects_unsafe_or_inference_urls_without_echoing_them() {
        for base in [
            "",
            "not a URL",
            "https:example.com",
            "https:///example.com",
            "ftp://example.com",
            "https://user:secret@example.com",
            "https://@example.com",
            "https://example.com?key=secret",
            "https://example.com#secret",
            "https://example.com/v1/chat/completions",
            "https://example.com/v1/responses/",
            "https://example.com/v1/messages",
            "https://example.com/v1/%6dessages",
            "https://example.com/v1/models",
            "https://example.com/v1/messages/..",
            "https://example.com/v1/%2e%2e",
            "https://example.com/v1%2fmessages",
            "https://example.com/v1\\messages",
            "https://example.com/v1/\n",
            "https://example.com/%00",
            "https://example.com/%",
            "https://example.com/%xx",
        ] {
            let error = models_url(base, ApiFormat::OpenAiChat).unwrap_err();
            assert!(!error.to_string().contains("secret"));
            assert!(!format!("{error:?}").contains("example.com"));
        }
    }

    #[test]
    fn parsing_distinguishes_empty_catalogues_from_invalid_responses() {
        assert!(
            parse_page(br#"{"data":[]}"#, false)
                .unwrap()
                .data
                .is_empty()
        );
        assert!(parse_page(br#"{"data":[],"has_more":false,"last_id":null}"#, true).is_ok());
        for body in [
            br#"{"error":{"message":"fixture-secret"}}"#.as_slice(),
            br#"{"data":[{"id":""}]}"#,
            br#"{"data":[{"id":"a\nb"}]}"#,
            br#"{"data":[{"id":123}]}"#,
            b"not json",
        ] {
            assert_eq!(
                parse_page(body, false).err(),
                Some(ModelListError::InvalidResponse)
            );
        }
        assert_eq!(
            parse_page(br#"{"data":[]}"#, true).err(),
            Some(ModelListError::InvalidResponse)
        );
        assert_eq!(
            parse_page(br#"{"data":[],"has_more":true}"#, true).err(),
            Some(ModelListError::InvalidPagination)
        );
    }

    // Every endpoint is loopback-only and serves a fixed script. No credentials
    // or provider configuration are read; failure has a bounded server lifetime.
    fn server(
        replies: Vec<(u16, String, String, Duration)>,
    ) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, headers, body, delay) in replies {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "loopback request did not arrive");
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("loopback accept failed: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut incoming = Vec::new();
                let mut buffer = [0; 1024];
                while !incoming.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).unwrap();
                    assert!(count > 0 && incoming.len() < 16 * 1024);
                    incoming.extend_from_slice(&buffer[..count]);
                }
                requests.push(String::from_utf8(incoming).unwrap());
                thread::sleep(delay);
                let framing = if headers.contains("Transfer-Encoding: chunked") {
                    String::new()
                } else {
                    format!("Content-Length: {}\r\n", body.len())
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} Test\r\nConnection: close\r\n{framing}{headers}\r\n{body}"
                );
            }
            requests
        });
        (base, handle)
    }

    fn json_reply(body: &str) -> (u16, String, String, Duration) {
        (
            200,
            "Content-Type: application/json\r\n".to_owned(),
            body.to_owned(),
            Duration::ZERO,
        )
    }

    #[test]
    fn loopback_empty_and_malformed_catalogues_are_not_the_same_result() {
        for (body, expected) in [
            (r#"{"data":[]}"#, Ok(Vec::new())),
            (
                r#"{"error":"fixture-secret"}"#,
                Err(ModelListError::InvalidResponse),
            ),
        ] {
            let (base, handle) = server(vec![json_reply(body)]);
            let result = smol::block_on(fetch_models(request(&base, ApiFormat::OpenAiChat)));
            handle.join().unwrap();
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn invalid_header_keys_fail_before_network_access() {
        for key in ["", " ", "key\r\nInjected: secret", "key\n", "\tkey"] {
            let mut request = request("http://127.0.0.1:1", ApiFormat::OpenAiChat);
            request.api_key = key.to_owned();
            assert_eq!(
                smol::block_on(fetch_models(request)),
                Err(ModelListError::InvalidApiKey)
            );
        }
    }

    #[test]
    fn loopback_checks_bearer_headers_for_both_openai_formats() {
        for format in [ApiFormat::OpenAiChat, ApiFormat::OpenAiResponses] {
            let (base, handle) = server(vec![json_reply(
                r#"{"data":[{"id":"a"},{"id":"a"},{"id":"b"}]}"#,
            )]);
            let result = smol::block_on(fetch_models(request(&format!("{base}/v1"), format)));
            let requests = handle.join().unwrap();
            assert_eq!(result.unwrap(), ["a", "b"]);
            let sent = requests[0].to_ascii_lowercase();
            assert!(sent.starts_with("get /v1/models http/1.1\r\n"));
            assert!(sent.contains("authorization: bearer fixture-secret\r\n"));
            assert!(!sent.contains("x-api-key"));
        }
    }

    #[test]
    fn loopback_checks_anthropic_headers_pagination_and_deduplication() {
        let (base, handle) = server(vec![
            json_reply(r#"{"data":[{"id":"a"}],"has_more":true,"last_id":"a/+"}"#),
            json_reply(r#"{"data":[{"id":"a"},{"id":"b"}],"has_more":false,"last_id":"b"}"#),
        ]);
        let result = smol::block_on(fetch_models(request(&base, ApiFormat::AnthropicMessages)));
        let requests = handle.join().unwrap();
        assert_eq!(result.unwrap(), ["a", "b"]);
        assert!(requests[0].starts_with("GET /v1/models HTTP/1.1\r\n"));
        assert!(requests[1].starts_with("GET /v1/models?after_id=a%2F%2B HTTP/1.1\r\n"));
        for sent in requests {
            let sent = sent.to_ascii_lowercase();
            assert!(sent.contains("x-api-key: fixture-secret\r\n"));
            assert!(sent.contains("anthropic-version: 2023-06-01\r\n"));
            assert!(!sent.contains("authorization:"));
        }
    }

    #[test]
    fn loopback_status_errors_are_typed_and_never_include_response_text() {
        for (status, expected) in [
            (401, ModelListError::Unauthorized),
            (403, ModelListError::Forbidden),
            (404, ModelListError::UnsupportedEndpoint),
            (405, ModelListError::UnsupportedEndpoint),
            (429, ModelListError::RateLimited),
            (500, ModelListError::HttpStatus(500)),
            (302, ModelListError::Redirect),
        ] {
            let (base, handle) = server(vec![(
                status,
                "Location: http://127.0.0.1:1/secret\r\n".to_owned(),
                "fixture-secret".to_owned(),
                Duration::ZERO,
            )]);
            let result = smol::block_on(fetch_models(request(&base, ApiFormat::OpenAiChat)));
            handle.join().unwrap();
            let error = result.unwrap_err();
            assert_eq!(error, expected);
            assert!(!error.to_string().contains("fixture-secret"));
            assert!(!format!("{error:?}").contains("fixture-secret"));
        }
        let debug = format!(
            "{:?}",
            request(
                "https://user:fixture-secret@example.com",
                ApiFormat::OpenAiChat
            )
        );
        assert!(!debug.contains("fixture-secret"));
        assert!(!debug.contains("example.com"));
    }

    #[test]
    fn loopback_rejects_repeated_cursors_and_oversized_bodies() {
        let page = r#"{"data":[{"id":"a"}],"has_more":true,"last_id":"a"}"#;
        let (base, handle) = server(vec![json_reply(page), json_reply(page)]);
        let result = smol::block_on(fetch_models(request(&base, ApiFormat::AnthropicMessages)));
        handle.join().unwrap();
        assert_eq!(result, Err(ModelListError::InvalidPagination));

        let (base, handle) = server(vec![json_reply(&" ".repeat(MAX_PAGE_BYTES + 1))]);
        let result = smol::block_on(fetch_models(request(&base, ApiFormat::OpenAiChat)));
        handle.join().unwrap();
        assert_eq!(result, Err(ModelListError::ResponseTooLarge));

        let oversized = " ".repeat(MAX_PAGE_BYTES + 1);
        let chunked = format!("{:x}\r\n{oversized}\r\n0\r\n\r\n", oversized.len());
        let (base, handle) = server(vec![(
            200,
            "Transfer-Encoding: chunked\r\n".to_owned(),
            chunked,
            Duration::ZERO,
        )]);
        let result = smol::block_on(fetch_models(request(&base, ApiFormat::OpenAiChat)));
        handle.join().unwrap();
        assert_eq!(result, Err(ModelListError::ResponseTooLarge));
    }

    #[test]
    fn loopback_enforces_model_page_and_aggregate_byte_limits() {
        let many_models = serde_json::json!({
            "data": (0..=MAX_MODELS).map(|id| serde_json::json!({"id": id.to_string()})).collect::<Vec<_>>()
        }).to_string();
        let (base, handle) = server(vec![json_reply(&many_models)]);
        let result = smol::block_on(fetch_models(request(&base, ApiFormat::OpenAiChat)));
        handle.join().unwrap();
        assert_eq!(result, Err(ModelListError::TooManyModels));

        let pages = (0..MAX_PAGES)
            .map(|index| {
                json_reply(&format!(
                    r#"{{"data":[{{"id":"{index}"}}],"has_more":true,"last_id":"{index}"}}"#
                ))
            })
            .collect();
        let (base, handle) = server(pages);
        let result = smol::block_on(fetch_models(request(&base, ApiFormat::AnthropicMessages)));
        assert_eq!(handle.join().unwrap().len(), MAX_PAGES);
        assert_eq!(result, Err(ModelListError::TooManyPages));

        let pages = (0..=MAX_TOTAL_BYTES / MAX_PAGE_BYTES)
            .map(|index| {
                let mut page = format!(
                    r#"{{"data":[{{"id":"{index}"}}],"has_more":true,"last_id":"{index}"}}"#
                );
                page.push_str(&" ".repeat(MAX_PAGE_BYTES - page.len()));
                json_reply(&page)
            })
            .collect();
        let (base, handle) = server(pages);
        let result = smol::block_on(fetch_models(request(&base, ApiFormat::AnthropicMessages)));
        handle.join().unwrap();
        assert_eq!(result, Err(ModelListError::ResponseTooLarge));
    }

    #[test]
    fn loopback_timeout_covers_response_waiting_and_all_pages() {
        let mut first = json_reply(r#"{"data":[{"id":"a"}],"has_more":true,"last_id":"a"}"#);
        first.3 = Duration::from_millis(80);
        let mut second = json_reply(r#"{"data":[{"id":"b"}],"has_more":false,"last_id":"b"}"#);
        second.3 = Duration::from_millis(150);
        let (base, handle) = server(vec![first, second]);
        let client = ReqwestClient::user_agent("tty7-model-list-test").unwrap();
        let result = smol::block_on(fetch_with_timeout(
            &client,
            &request(&base, ApiFormat::AnthropicMessages),
            Duration::from_millis(160),
        ));
        handle.join().unwrap();
        assert_eq!(result, Err(ModelListError::Timeout));
    }
}
