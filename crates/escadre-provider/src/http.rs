//! HTTP for built-in providers that manage agents through an API (M6 spec §4.1). The core gives
//! each API placement a transport bound to its account: providers build requests, the transport
//! adds the key, and no provider ever sees it. These types never cross the plugin protocol.

use std::fmt;

use crate::Result;
use crate::spec::Bytes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Delete,
}

impl Method {
    /// `GET`, `POST` or `DELETE`.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Delete => "DELETE",
        }
    }
}

/// `Debug` shows header names and the body's length only: a request a test server receives holds
/// the key, and a body can hold skill files.
#[derive(Clone, PartialEq)]
pub struct HttpRequest {
    pub method: Method,
    /// `/v1/agents`, relative to the account's base URL.
    pub path: String,
    /// Unencoded, in order; the transport encodes them.
    pub query: Vec<(String, String)>,
    /// Lowercase names; never authentication (M6 spec §3.4).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// `Debug` shows header names and the body's length only: an error body can echo the key.
#[derive(Clone, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    /// Lowercase names.
    pub headers: Vec<(String, String)>,
    /// The provider decides whether it's readable.
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// The first value of header `name` (lowercase).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("query", &self.query)
            .field("headers", &Names(&self.headers))
            .field("body", &Bytes(self.body.len()))
            .finish()
    }
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("headers", &Names(&self.headers))
            .field("body", &Bytes(self.body.len()))
            .finish()
    }
}

/// The names of headers in a `Debug`, without their values.
struct Names<'a>(&'a [(String, String)]);

impl fmt::Debug for Names<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}

pub trait HttpTransport: Send + Sync {
    /// Sends one request to the placement's account. Any HTTP status is `Ok`;
    /// `Err` only when no response came back (`api/unreachable`).
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse>;
}

/// Headers a request may never set: the transport sends the key and frames the request itself.
pub const RESERVED_HEADERS: [&str; 6] = [
    "authorization",
    "x-api-key",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
];

/// Whether the core's transport forwards `request` (M6 spec §3.4 step 1): its path starts with
/// `/` and holds no `//`, `://`, `?` or `#` and no `.` or `..` segment, no header is reserved
/// (names compared ignoring case), and no header name or value holds CR or LF.
pub fn is_forwardable(request: &HttpRequest) -> bool {
    let path = &request.path;
    let path_ok = path.starts_with('/')
        && !["//", "://", "?", "#"].iter().any(|bad| path.contains(bad))
        && !path.split('/').any(is_dot_segment);
    let headers_ok = request.headers.iter().all(|(name, value)| {
        !RESERVED_HEADERS
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved))
            && !name.contains(['\r', '\n'])
            && !value.contains(['\r', '\n'])
    });
    path_ok && headers_ok
}

/// Whether `segment` is `.` or `..`, its dots written plainly or as `%2e`: a server can resolve
/// it to another path.
fn is_dot_segment(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().replace("%2e", ".").as_str(),
        "." | ".."
    )
}
