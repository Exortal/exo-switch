//! Optional public artwork comparison. Fixed origins, no credentials or uploads.
use super::*;
use dom_query::Document;
use reqwest::{Client, Url};
use std::{collections::HashSet, time::Duration};

const SITE: &str = "https://pelicanbenchmark.com";
const WORKS: &str = "https://works.pelicanbenchmark.com";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::dubias) struct Reference {
    pub(in crate::dubias) model: String,
    pub(in crate::dubias) source: String,
    pub(in crate::dubias) result: String,
    pub(in crate::dubias) fetched: String,
    pub(in crate::dubias) artwork: Print,
    pub(in crate::dubias) similarity: Option<f64>,
    pub(in crate::dubias) exact: Option<String>,
}

fn model_key(label: &str) -> (String, String) {
    let label = label
        .split(" — ")
        .next()
        .unwrap_or(label)
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let mut parts = label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>();
    let effort = if parts
        .last()
        .is_some_and(|s| matches!(*s, "minimal" | "low" | "medium" | "high" | "xhigh" | "max"))
    {
        parts.pop().unwrap()
    } else {
        ""
    };
    if parts
        .first()
        .is_some_and(|s| matches!(*s, "openai" | "anthropic" | "google"))
    {
        parts.remove(0);
    }
    (parts.join("-"), effort.into())
}

fn matches(model: &str, label: &str) -> bool {
    let (want, effort) = model_key(model);
    let (have, actual) = model_key(label);
    !want.is_empty() && want == have && (effort.is_empty() || effort == actual)
}

fn cards(html: &str, model: &str) -> Vec<(String, String)> {
    let doc = Document::from(html);
    doc.select("a.card[href]")
        .iter()
        .filter_map(|card| {
            let label = card.select(".card-model").text().trim().to_string();
            let href = card.attr("href")?;
            let id = href.strip_prefix("/results/")?;
            (matches(model, &label)
                && !id.is_empty()
                && id.len() <= 160
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
            .then(|| (id.into(), label))
        })
        .take(100)
        .collect()
}

async fn get(client: &Client, url: Url, max: usize) -> Result<String, &'static str> {
    let mut res = client
        .get(url)
        .header("User-Agent", "ExoSwitch/PelicanReferences")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| "Gallery unavailable")?;
    if !res.status().is_success() {
        return Err("Gallery request rejected");
    }
    let mut bytes = vec![];
    while let Some(chunk) = res.chunk().await.map_err(|_| "Incomplete gallery item")? {
        if bytes.len() + chunk.len() > max {
            return Err("Gallery item exceeds size limit");
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "Invalid gallery text")
}

pub(in crate::dubias) async fn fetch(
    model: &str,
    profile: Profile,
    limit: u8,
) -> Result<Vec<Reference>, &'static str> {
    if limit == 0 {
        return Ok(vec![]);
    }
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| "Gallery client unavailable")?;
    let (page, extension, profile) = if profile.html() {
        ("/animated", "html", Profile::StaticHtml)
    } else {
        ("/", "svg", Profile::StaticSvg)
    };
    let mut url = Url::parse(&format!("{SITE}{page}")).unwrap();
    let html = get(&client, url.clone(), 2 * 1024 * 1024).await?;
    let mut list = cards(&html, model);
    if list.len() < usize::from(limit) {
        let filter = {
            let doc = Document::from(html.as_str());
            doc.select("select option[value]").iter().find_map(|opt| {
                let value = opt.attr("value")?.to_string();
                (model_key(&value).0 == model_key(model).0).then_some(value)
            })
        };
        if let Some(filter) = filter {
            url.query_pairs_mut().append_pair("model", &filter);
            list.extend(cards(&get(&client, url, 2 * 1024 * 1024).await?, model));
        }
    }
    let mut seen = HashSet::new();
    let mut out = vec![];
    let mut attempted = 0;
    for (id, label) in list {
        if !seen.insert(id.clone()) {
            continue;
        }
        attempted += 1;
        let source = format!("{WORKS}/{id}.{extension}");
        if let Ok(content) = get(&client, Url::parse(&source).unwrap(), 256 * 1024).await {
            if let Some(artwork) = Challenge::with_profile(profile).read(&content) {
                if !artwork.geometry.is_empty() {
                    out.push(Reference {
                        model: label,
                        source,
                        result: format!("{SITE}/results/{id}"),
                        fetched: chrono::Utc::now().to_rfc3339(),
                        artwork,
                        similarity: None,
                        exact: None,
                    });
                }
            }
        }
        if out.len() >= usize::from(limit.min(5)) || attempted >= 10 {
            break;
        }
    }
    Ok(out)
}

impl Reference {
    pub(in crate::dubias) fn compare(&self, art: &Print) -> Self {
        let mut result = self.clone();
        result.similarity = art.overlap(&self.artwork);
        result.exact = art
            .reuse(|k| self.artwork.keys().any(|old| k == old))
            .map(str::to_string);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_release_effort_and_safe_asset_identifiers() {
        assert!(matches(
            "openai/gpt-6.2-astra-high",
            "GPT-6.2 Astra (High) — Classic SVG Pelican Test Result by Anonymous"
        ));
        assert!(!matches("gpt-6.2-astra-high", "GPT-6.2 Astra (Low)"));
        assert!(!matches("gpt-6.2-astra", "GPT-6.2 Sol"));
        let html = r#"<a class="card" href="/results/good-id"><b class="card-model">GPT-6.2 Astra (High)</b></a><a class="card" href="/results/../bad"><b class="card-model">GPT-6.2 Astra</b></a>"#;
        assert_eq!(cards(html, "gpt-6.2-astra").len(), 1);
    }
}
