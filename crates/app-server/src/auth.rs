use axum::http::header::{COOKIE, HOST, LOCATION, ORIGIN, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use codenova_common::crypto::{constant_time_eq, random_token_hex};
use serde_json::json;

pub const SESSION_COOKIE_NAME: &str = "codenova_session";
pub const TOKEN_HEADER_NAME: &str = "x-codenova-token";

#[derive(Debug, Clone)]
pub struct AuthState {
    token: String,
    port: u16,
}

impl AuthState {
    pub fn new(port: u16) -> Result<Self, String> {
        let token = random_token_hex(32).map_err(|e| e.to_string())?;
        Ok(Self { token, port })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn verify_token(&self, candidate: &str) -> bool {
        constant_time_eq(candidate.as_bytes(), self.token.as_bytes())
    }

    pub fn validate_host(&self, headers: &HeaderMap) -> bool {
        let mut all = headers.get_all(HOST).iter();
        let Some(first) = all.next() else {
            return false;
        };
        if all.next().is_some() {
            return false;
        }
        let Ok(raw) = first.to_str() else {
            return false;
        };
        is_allowed_loopback_host(raw.trim(), self.port)
    }

    pub fn validate_origin(&self, headers: &HeaderMap) -> bool {
        let mut all = headers.get_all(ORIGIN).iter();
        let Some(first) = all.next() else {
            return true;
        };
        if all.next().is_some() {
            return false;
        }
        let Ok(raw) = first.to_str() else {
            return false;
        };
        is_allowed_loopback_origin(raw.trim(), self.port)
    }

    /// Validates Host & Origin (403 on failure), then checks X-CodeNova-Token header,
    /// `codenova_session` cookie, or optional query token (401 missing / 403 invalid).
    pub fn authorize(
        &self,
        headers: &HeaderMap,
        query_token: Option<&str>,
    ) -> Result<(), Response> {
        if !self.validate_host(headers) {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "INVALID_HOST",
                "Host header must target loopback server",
            ));
        }
        if !self.validate_origin(headers) {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "INVALID_ORIGIN",
                "Origin header is not permitted",
            ));
        }

        let mut provided: Option<String> = None;
        if let Some(hdr) = headers.get(TOKEN_HEADER_NAME) {
            let val = hdr.to_str().unwrap_or("");
            provided = Some(val.to_string());
        } else if let Some(tok) = query_token {
            provided = Some(tok.to_string());
        } else if let Some(cookie_tok) = extract_session_cookie(headers) {
            provided = Some(cookie_tok);
        }

        match provided {
            None => Err(json_error(
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
                "authentication token or session cookie required",
            )),
            Some(tok) if self.verify_token(&tok) => Ok(()),
            Some(_) => Err(json_error(
                StatusCode::FORBIDDEN,
                "INVALID_TOKEN",
                "invalid authentication token",
            )),
        }
    }

    pub fn session_redirect_response(&self) -> Response {
        let cookie = format!(
            "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/",
            self.token
        );
        let mut resp = StatusCode::FOUND.into_response();
        resp.headers_mut()
            .insert(LOCATION, HeaderValue::from_static("/"));
        if let Ok(val) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().append(SET_COOKIE, val);
        }
        resp
    }
}

pub fn json_error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({
            "error": message.into(),
            "code": code,
        })),
    )
        .into_response()
}

fn is_allowed_loopback_host(host: &str, port: u16) -> bool {
    let expected_ip = format!("127.0.0.1:{port}");
    let expected_name = format!("localhost:{port}");
    host.eq_ignore_ascii_case(&expected_ip) || host.eq_ignore_ascii_case(&expected_name)
}

fn is_allowed_loopback_origin(origin: &str, port: u16) -> bool {
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("HTTP://"))
    else {
        return false;
    };
    is_allowed_loopback_host(rest, port)
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    let prefix = format!("{SESSION_COOKIE_NAME}=");
    for hdr in headers.get_all(COOKIE) {
        let Ok(raw) = hdr.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some(val) = trimmed.strip_prefix(&prefix) {
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_origin_and_token_validation_rules() {
        let auth = AuthState::new(4321).unwrap();
        assert_eq!(auth.token().len(), 64);

        let mut headers = HeaderMap::new();
        headers.insert(HOST, "127.0.0.1:4321".parse().unwrap());
        assert_eq!(
            auth.authorize(&headers, None).unwrap_err().status(),
            StatusCode::UNAUTHORIZED
        );

        headers.insert(TOKEN_HEADER_NAME, "wrong".parse().unwrap());
        assert_eq!(
            auth.authorize(&headers, None).unwrap_err().status(),
            StatusCode::FORBIDDEN
        );

        headers.insert(TOKEN_HEADER_NAME, auth.token().parse().unwrap());
        assert!(auth.authorize(&headers, None).is_ok());

        headers.insert(ORIGIN, "https://evil.example".parse().unwrap());
        assert_eq!(
            auth.authorize(&headers, None).unwrap_err().status(),
            StatusCode::FORBIDDEN
        );

        headers.insert(ORIGIN, "http://localhost:4321".parse().unwrap());
        assert!(auth.authorize(&headers, None).is_ok());

        headers.insert(HOST, "evil.example:4321".parse().unwrap());
        assert_eq!(
            auth.authorize(&headers, None).unwrap_err().status(),
            StatusCode::FORBIDDEN
        );

        headers.insert(HOST, "localhost:4321".parse().unwrap());
        headers.remove(TOKEN_HEADER_NAME);
        headers.insert(
            COOKIE,
            format!("foo=bar; {SESSION_COOKIE_NAME}={}", auth.token())
                .parse()
                .unwrap(),
        );
        assert!(auth.authorize(&headers, None).is_ok());
    }
}
