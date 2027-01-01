//! Model discovery is GET-only. Use opaque native cursors only on the same
//! catalog URL. A partially read list must never trigger fallback prompts.
use super::*;

const MAX_PAGES: usize = 16;
const LIMIT: usize = 4 << 20;

fn items(v: &Value) -> Result<&[Value], &'static str> {
    if crate::proxy::streams::failed(v) {
        return Err("The model list contained an API error.");
    }
    v["data"]
        .as_array()
        .or_else(|| v["models"].as_array())
        .or_else(|| v.as_array())
        .map(Vec::as_slice)
        .ok_or("The provider omitted a catalog page.")
}

fn collect_models(values: &[Value], models: &mut Vec<String>, seen: &mut HashSet<String>) {
    for item in values {
        if item["supportedGenerationMethods"]
            .as_array()
            .is_some_and(|methods| !methods.iter().any(|m| m == "generateContent"))
        {
            continue;
        }
        if let Some(id) = item
            .as_str()
            .or_else(|| item["id"].as_str())
            .or_else(|| item["name"].as_str())
        {
            let id = id.trim().strip_prefix("models/").unwrap_or(id.trim());
            if !id.is_empty() && seen.insert(id.to_lowercase()) {
                models.push(id.into());
            }
        }
    }
}

fn sort(models: &mut [String]) {
    models.sort_by_cached_key(|id| (model_rank(id), id.to_lowercase()));
}

#[cfg(test)]
pub(super) fn parse_sorted_models(body: &str) -> Vec<String> {
    let mut models = Vec::new();
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Ok(values) = items(&val) {
            collect_models(values, &mut models, &mut HashSet::new());
        }
    }
    sort(&mut models);
    models
}

pub(super) async fn fetch(
    client: &reqwest::Client,
    entry: &ProviderEntry,
    key: &str,
    cancelled: impl Fn() -> bool,
) -> Result<(RelayRes, Vec<String>), &'static str> {
    let url = format!("{}/models", normalize_base_url(&entry.base_url));
    let mut page = reqwest::Url::parse(&url).map_err(|_| "Invalid provider address.")?;
    let gemini = crate::wire::native_path("models", entry);
    let messages = crate::wire::native_path("messages", entry);
    let mut cursors = HashSet::new();
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    let mut listed = 0;
    let mut bytes = 0;
    let started = Instant::now();
    for index in 0..MAX_PAGES {
        if cancelled() {
            return Err("Catalog scan stopped.");
        }
        let mut res = invoke_relay_request(client, entry, page.as_str(), key, None, false, 0).await;
        res.ms = started.elapsed().as_millis() as u64;
        if !res.ok {
            if index == 0 && !(200..300).contains(&res.code) {
                return Ok((res, models));
            }
            return Err("The provider could not finish the model list.");
        }
        bytes += res.body.len();
        if bytes > LIMIT {
            return Err("The model list exceeded 4 MiB.");
        }
        let Ok(val) = serde_json::from_str::<Value>(&res.body) else {
            let start = res.body.trim_start().to_ascii_lowercase();
            if index == 0 && (start.starts_with("<!doctype") || start.starts_with("<html")) {
                return Ok((res, models));
            }
            return Err("The provider returned an invalid catalog page.");
        };
        let values = items(&val)?;
        listed += values.len();
        collect_models(values, &mut models, &mut seen);
        let cursor = if gemini && !val["nextPageToken"].is_null() && val["nextPageToken"] != "" {
            Some(("pageToken", &val["nextPageToken"]))
        } else if messages && val["has_more"] == true {
            Some(("after_id", &val["last_id"]))
        } else {
            None
        };
        let Some((param, value)) = cursor else {
            if (listed > 0 || index > 0) && models.is_empty() {
                return Err("The catalog has no usable text generation models.");
            }
            sort(&mut models);
            return Ok((res, models));
        };
        let token = value
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 4096)
            .ok_or("Invalid model list cursor.")?;
        if !cursors.insert(token.to_owned()) {
            return Err("The model list repeated a cursor.");
        }
        page.query_pairs_mut().clear().append_pair(param, token);
    }
    Err("Model listing stopped after 16 pages.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, http::HeaderMap, routing::get, Json, Router};
    use std::sync::atomic::AtomicUsize;

    async fn catalog_page(
        axum::extract::State(hits): axum::extract::State<Arc<AtomicUsize>>,
        headers: HeaderMap,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        hits.fetch_add(1, Ordering::SeqCst);
        let token = "a+b&c=/";
        let next = q.get("after_id").or_else(|| q.get("pageToken"));
        if let Some(cursor) = next {
            assert_eq!(cursor, token);
            assert_eq!(q.len(), 1);
        }
        let key = headers
            .get("x-api-key")
            .or_else(|| headers.get("x-goog-api-key"))
            .unwrap();
        Json(if key == "empty" {
            json!({"models":[{"name":"models/embed","supportedGenerationMethods":["embedContent"]}]})
        } else if key == "repeat" {
            json!({"models":["partial"],"nextPageToken":token})
        } else if key == "gemini" {
            assert!(headers.contains_key("x-goog-api-key"));
            if next.is_none() {
                json!({"models":["b"],"nextPageToken":token})
            } else {
                assert!(q.contains_key("pageToken"));
                json!({"models":["B", "models/a"]})
            }
        } else {
            assert_eq!(headers["anthropic-version"], "2023-06-01");
            if next.is_none() {
                json!({"data":[{"id":"b"}],"has_more":true,"last_id":token})
            } else {
                assert!(q.contains_key("after_id"));
                json!({"data":[{"id":"a"}],"has_more":false})
            }
        })
    }

    #[tokio::test]
    async fn native_pages_keep_headers_deduplicate_and_stop_on_bad_cursors() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/v1/models", get(catalog_page))
            .with_state(hits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (protocol, key) in [
            ("gemini", "gemini"),
            ("anthropic", "anthropic"),
            ("gemini", "repeat"),
            ("gemini", "empty"),
        ] {
            let entry = serde_json::from_value(
                json!({"name":"fixture", "protocol":protocol, "base_url":base}),
            )
            .unwrap();
            let result = fetch(&client, &entry, key, || false).await;
            if key == protocol {
                assert_eq!(result.unwrap().1, ["a", "b"]);
            } else {
                assert!(result.is_err());
            }
        }
        assert_eq!(hits.load(Ordering::SeqCst), 7);
    }
}
