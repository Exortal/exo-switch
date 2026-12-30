//! Bound the decoded body, not just Content-Length. Streaming answers have
//! their own per-frame limits; do not buffer them here.
use bytes::Bytes;
use reqwest::Response;
use serde_json::Value;

pub const MAX_ANSWER: usize = 64 << 20;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    Interrupted,
}

pub async fn bytes(mut response: Response, limit: usize) -> Result<Bytes, Error> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Error::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await.map_err(|_| Error::Interrupted)? {
        if body.len().saturating_add(piece.len()) > limit {
            return Err(Error::TooLarge);
        }
        body.extend_from_slice(&piece);
    }
    Ok(body.into())
}

pub async fn text(response: Response, limit: usize) -> Result<String, &'static str> {
    let body = bytes(response, limit).await.map_err(|error| match error {
        Error::TooLarge => "The provider reply exceeded the size limit.",
        Error::Interrupted => "Incomplete provider reply.",
    })?;
    String::from_utf8(body.into()).map_err(|_| "The provider reply is not UTF-8.")
}

pub async fn json(response: Response, limit: usize) -> Option<Value> {
    let body = bytes(response, limit).await.ok()?;
    serde_json::from_slice(&body).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn caps_advertised_and_chunked_answers_without_returning_partial_success() {
        let announced = axum::http::Response::builder()
            .header("content-length", 12)
            .body("012345678901")
            .unwrap();
        assert_eq!(bytes(announced.into(), 10).await, Err(Error::TooLarge));
        let chunks = || {
            let pieces = futures_util::stream::iter([Ok::<_, std::io::Error>("part"), Ok(" two")]);
            axum::http::Response::new(reqwest::Body::wrap_stream(pieces)).into()
        };
        assert_eq!(bytes(chunks(), 7).await, Err(Error::TooLarge));
        assert_eq!(bytes(chunks(), 8).await.unwrap(), "part two");
    }
}
