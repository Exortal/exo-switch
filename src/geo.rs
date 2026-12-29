//! Where each provider's server is, for the map on the Routing tab.
//!
//! The provider's address is resolved and looked up by IP (geojs.io, then
//! ipwho.is). Only the server's IP is sent, never a key or a provider name.
//! Providers behind Cloudflare hide their real server; for those the nearest
//! Cloudflare site is reported and marked as such.

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use crate::config::{atomic_write_file, data_dir, normalize_base_url, ProxyConfig};

const KEEP_SECS: i64 = 7 * 24 * 3600;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct Place {
    /// ok, cloudflare, local or unknown
    kind: String,
    city: String,
    country: String,
    org: String,
    lat: f64,
    lon: f64,
    ip: String,
    at: i64,
}

type Cache = HashMap<String, Place>;

fn cache_path() -> std::path::PathBuf {
    data_dir().join("server_locations.json")
}

fn load_cache() -> Cache {
    std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// False for private ranges and for the fake addresses that VPN and proxy apps
/// hand out (198.18.0.0/15, 100.64.0.0/10).
fn is_public(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, ..] = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_multicast()
                || v.is_broadcast()
                || a == 0
                || (a == 198 && (b == 18 || b == 19))
                || (a == 100 && (64..128).contains(&b)))
        }
        IpAddr::V6(v) => {
            let head = v.segments()[0];
            !(v.is_loopback()
                || v.is_unspecified()
                || head & 0xfe00 == 0xfc00
                || head & 0xffc0 == 0xfe80)
        }
    }
}

fn is_local_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".local")
        || host.parse::<IpAddr>().is_ok_and(|ip| !is_public(&ip))
}

/// Public address of `host`, and whether this PC resolves it to that directly.
async fn resolve(client: &reqwest::Client, host: &str) -> Option<(IpAddr, bool)> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some((ip, true));
    }
    let found: Vec<IpAddr> = tokio::time::timeout(TIMEOUT, tokio::net::lookup_host((host, 443)))
        .await
        .ok()
        .and_then(Result::ok)
        .map(|a| a.map(|s| s.ip()).filter(is_public).collect())
        .unwrap_or_default();
    if let Some(ip) = found.iter().find(|i| i.is_ipv4()).or(found.first()) {
        return Some((*ip, true));
    }
    // A VPN or proxy app answered with a placeholder: ask a public resolver.
    let resp = client
        .get("https://cloudflare-dns.com/dns-query")
        .query(&[("name", host), ("type", "A")])
        .header("Accept", "application/dns-json")
        .timeout(TIMEOUT)
        .send()
        .await
        .ok()?;
    let v = crate::reply::json(resp, 256 << 10).await?;
    v.get("Answer")?
        .as_array()?
        .iter()
        .filter_map(|a| a.get("data")?.as_str()?.parse::<Ipv4Addr>().ok())
        .map(IpAddr::V4)
        .find(is_public)
        .map(|ip| (ip, false))
}

/// Three-letter code of the Cloudflare site that answers for `host`, if any.
async fn cloudflare_site(client: &reqwest::Client, host: &str) -> Option<String> {
    let resp = client
        .get(format!("https://{host}/cdn-cgi/trace"))
        .timeout(TIMEOUT)
        .send()
        .await
        .ok()?;
    parse_trace(&crate::reply::text(resp, 64 << 10).await.ok()?)
}

fn parse_trace(body: &str) -> Option<String> {
    let get = |k: &str| body.lines().find_map(|l| l.strip_prefix(k));
    get("fl=")?;
    get("colo=").filter(|c| c.len() == 3).map(str::to_string)
}

fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Both services: geojs.io sends coordinates as text, ipwho.is as numbers.
fn parse_place(v: &Value) -> Option<Place> {
    let num = |k: &str| {
        let x = v.get(k)?;
        x.as_f64().or_else(|| x.as_str()?.parse().ok())
    };
    let org = v
        .pointer("/connection/org")
        .and_then(Value::as_str)
        .map_or_else(|| text(v, "organization_name"), str::to_string);
    Some(Place {
        kind: "ok".into(),
        city: text(v, "city"),
        country: text(v, "country"),
        org,
        lat: num("latitude")?,
        lon: num("longitude")?,
        ip: text(v, "ip"),
        at: 0,
    })
}

/// Location of `ip`, or of this PC's own connection when `ip` is None.
async fn locate(client: &reqwest::Client, ip: Option<IpAddr>) -> Option<Place> {
    let urls = match ip {
        Some(ip) => [
            format!("https://get.geojs.io/v1/ip/geo/{ip}.json"),
            format!("https://ipwho.is/{ip}"),
        ],
        None => [
            "https://get.geojs.io/v1/ip/geo.json".into(),
            "https://ipwho.is/".into(),
        ],
    };
    for url in urls {
        let Ok(resp) = client.get(url).timeout(TIMEOUT).send().await else {
            continue;
        };
        if let Some(p) = crate::reply::json(resp, 256 << 10)
            .await
            .as_ref()
            .and_then(parse_place)
        {
            return Some(p);
        }
    }
    None
}

async fn find_place(client: &reqwest::Client, host: &str) -> Place {
    if is_local_host(host) {
        return Place {
            kind: "local".into(),
            ..Default::default()
        };
    }
    let (addr, site) = tokio::join!(resolve(client, host), cloudflare_site(client, host));
    let ip = addr.map(|a| a.0);
    if let Some((city, lat, lon)) = site.as_deref().and_then(cloudflare_city) {
        return Place {
            kind: "cloudflare".into(),
            city: city.into(),
            org: "Cloudflare".into(),
            lat,
            lon,
            ip: ip.map(|i| i.to_string()).unwrap_or_default(),
            ..Default::default()
        };
    }
    let Some(ip) = ip else {
        return Place {
            kind: "unknown".into(),
            ..Default::default()
        };
    };
    let mut p = locate(client, Some(ip)).await.unwrap_or(Place {
        kind: "unknown".into(),
        ..Default::default()
    });
    if site.is_some() && p.kind == "ok" {
        p.kind = "cloudflare".into();
    }
    p.ip = ip.to_string();
    p
}

/// Time to open a connection, best of two. None when a VPN or proxy app sits in
/// between, because that would only measure the app.
async fn latency(host: &str) -> Option<u64> {
    if is_local_host(host) {
        return None;
    }
    let addr: SocketAddr = tokio::time::timeout(TIMEOUT, tokio::net::lookup_host((host, 443)))
        .await
        .ok()?
        .ok()?
        .find(|a| is_public(&a.ip()))?;
    let mut best = None;
    for _ in 0..2 {
        let t = Instant::now();
        let ok = tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect(addr));
        if !matches!(ok.await, Ok(Ok(_))) {
            break;
        }
        let ms = (t.elapsed().as_millis() as u64).max(1);
        best = Some(best.map_or(ms, |b: u64| b.min(ms)));
    }
    best
}

pub async fn locations(
    client: &reqwest::Client,
    cfg: &ProxyConfig,
    all: bool,
    refresh: bool,
) -> Value {
    let wanted: Vec<(String, String, String, bool)> = cfg
        .providers
        .iter()
        .filter_map(|(id, p)| {
            let url = reqwest::Url::parse(&normalize_base_url(&p.base_url)).ok()?;
            let host = url.host_str()?.trim_matches(['[', ']']).to_string();
            Some((id.clone(), p.name.clone(), host, p.usable(cfg, id)))
        })
        .filter(|(_, _, host, keyed)| !host.is_empty() && (all || *keyed))
        .collect();

    let now = chrono::Utc::now().timestamp();
    let old = load_cache();
    let mut hosts: Vec<&str> = wanted.iter().map(|w| w.2.as_str()).collect();
    hosts.sort_unstable();
    hosts.dedup();

    const ME: &str = "(this pc)";
    let fresh = |k: &str| {
        old.get(k)
            .filter(|p| !refresh && now - p.at < KEEP_SECS && p.kind != "unknown")
            .cloned()
    };
    let found = join_all(hosts.iter().map(|h| async {
        let place = async {
            match fresh(h) {
                Some(p) => p,
                None => Place {
                    at: now,
                    ..find_place(client, h).await
                },
            }
        };
        let (place, ms) = tokio::join!(place, latency(h));
        (h.to_string(), place, ms)
    }));
    let me = async {
        match fresh(ME) {
            Some(p) => Some(p),
            None if hosts.iter().all(|host| is_local_host(host)) => None,
            None => locate(client, None).await.map(|p| Place {
                at: now,
                ip: String::new(),
                ..p
            }),
        }
    };
    let (found, me) = tokio::join!(found, me);

    let mut cache = old.clone();
    for (h, p, _) in &found {
        cache.insert(h.clone(), p.clone());
    }
    if let Some(p) = &me {
        cache.insert(ME.into(), p.clone());
    }
    if cache != old {
        if let Ok(body) = serde_json::to_vec_pretty(&cache) {
            let _ = atomic_write_file(&cache_path(), &body);
        }
    }

    let servers: Vec<Value> = wanted
        .iter()
        .filter_map(|(id, name, host, keyed)| {
            let (_, p, ms) = found.iter().find(|f| f.0 == *host)?;
            Some(json!({
                "id": id, "name": name, "host": host, "keyed": keyed, "latency_ms": ms,
                "kind": p.kind, "city": p.city, "country": p.country, "org": p.org,
                "lat": p.lat, "lon": p.lon, "ip": p.ip,
            }))
        })
        .collect();
    json!({
        "ok": true,
        "you": me.map(|p| json!({ "city": p.city, "country": p.country, "lat": p.lat, "lon": p.lon })),
        "servers": servers,
    })
}

/// Cities of the busier Cloudflare sites. Others fall back to an IP lookup.
fn cloudflare_city(code: &str) -> Option<(&'static str, f64, f64)> {
    const SITES: &[(&str, &str, f64, f64)] = &[
        ("AMS", "Amsterdam", 52.4, 4.9),
        ("ARN", "Stockholm", 59.3, 18.1),
        ("ATH", "Athens", 38.0, 23.7),
        ("ATL", "Atlanta", 33.7, -84.4),
        ("BCN", "Barcelona", 41.4, 2.2),
        ("BKK", "Bangkok", 13.8, 100.5),
        ("BLR", "Bengaluru", 13.0, 77.6),
        ("BOM", "Mumbai", 19.1, 72.9),
        ("BOS", "Boston", 42.4, -71.1),
        ("BRU", "Brussels", 50.9, 4.4),
        ("BUD", "Budapest", 47.5, 19.0),
        ("CAI", "Cairo", 30.0, 31.2),
        ("CCU", "Kolkata", 22.6, 88.4),
        ("CDG", "Paris", 48.9, 2.4),
        ("CGK", "Jakarta", -6.2, 106.8),
        ("CMB", "Colombo", 6.9, 79.9),
        ("CPH", "Copenhagen", 55.7, 12.6),
        ("CPT", "Cape Town", -33.9, 18.4),
        ("DAC", "Dhaka", 23.8, 90.4),
        ("DEL", "Delhi", 28.6, 77.2),
        ("DEN", "Denver", 39.7, -105.0),
        ("DFW", "Dallas", 32.8, -96.8),
        ("DME", "Moscow", 55.8, 37.6),
        ("DOH", "Doha", 25.3, 51.5),
        ("DUB", "Dublin", 53.3, -6.3),
        ("DUS", "Düsseldorf", 51.2, 6.8),
        ("DXB", "Dubai", 25.2, 55.3),
        ("EWR", "Newark", 40.7, -74.2),
        ("EZE", "Buenos Aires", -34.6, -58.4),
        ("FCO", "Rome", 41.9, 12.5),
        ("FRA", "Frankfurt", 50.1, 8.7),
        ("GRU", "São Paulo", -23.5, -46.6),
        ("HAM", "Hamburg", 53.6, 10.0),
        ("HAN", "Hanoi", 21.0, 105.8),
        ("HEL", "Helsinki", 60.2, 24.9),
        ("HKG", "Hong Kong", 22.3, 114.2),
        ("HYD", "Hyderabad", 17.4, 78.5),
        ("IAD", "Ashburn", 39.0, -77.5),
        ("IAH", "Houston", 29.8, -95.4),
        ("ICN", "Seoul", 37.6, 127.0),
        ("ISB", "Islamabad", 33.7, 73.1),
        ("IST", "Istanbul", 41.0, 29.0),
        ("JNB", "Johannesburg", -26.2, 28.0),
        ("KBP", "Kyiv", 50.5, 30.5),
        ("KHH", "Kaohsiung", 22.6, 120.3),
        ("KHI", "Karachi", 24.9, 67.0),
        ("KIX", "Osaka", 34.7, 135.5),
        ("KTM", "Kathmandu", 27.7, 85.3),
        ("KUL", "Kuala Lumpur", 3.1, 101.7),
        ("LAX", "Los Angeles", 34.1, -118.2),
        ("LED", "Saint Petersburg", 59.9, 30.3),
        ("LHE", "Lahore", 31.5, 74.3),
        ("LHR", "London", 51.5, -0.1),
        ("LIS", "Lisbon", 38.7, -9.1),
        ("LOS", "Lagos", 6.5, 3.4),
        ("MAA", "Chennai", 13.1, 80.3),
        ("MAD", "Madrid", 40.4, -3.7),
        ("MAN", "Manchester", 53.5, -2.2),
        ("MEL", "Melbourne", -37.8, 145.0),
        ("MEX", "Mexico City", 19.4, -99.1),
        ("MIA", "Miami", 25.8, -80.2),
        ("MNL", "Manila", 14.6, 121.0),
        ("MRS", "Marseille", 43.3, 5.4),
        ("MUC", "Munich", 48.1, 11.6),
        ("MXP", "Milan", 45.5, 9.2),
        ("NBO", "Nairobi", -1.3, 36.8),
        ("NRT", "Tokyo", 35.7, 139.7),
        ("ORD", "Chicago", 41.9, -87.6),
        ("OSL", "Oslo", 59.9, 10.8),
        ("OTP", "Bucharest", 44.4, 26.1),
        ("PDX", "Portland", 45.5, -122.7),
        ("PER", "Perth", -31.9, 115.9),
        ("PHX", "Phoenix", 33.4, -112.1),
        ("PRG", "Prague", 50.1, 14.4),
        ("RUH", "Riyadh", 24.7, 46.7),
        ("SCL", "Santiago", -33.4, -70.7),
        ("SEA", "Seattle", 47.6, -122.3),
        ("SGN", "Ho Chi Minh City", 10.8, 106.7),
        ("SIN", "Singapore", 1.3, 103.8),
        ("SJC", "San Jose", 37.3, -121.9),
        ("SOF", "Sofia", 42.7, 23.3),
        ("SYD", "Sydney", -33.9, 151.2),
        ("TLV", "Tel Aviv", 32.1, 34.8),
        ("TPE", "Taipei", 25.0, 121.6),
        ("VIE", "Vienna", 48.2, 16.4),
        ("WAW", "Warsaw", 52.2, 21.0),
        ("YUL", "Montréal", 45.5, -73.6),
        ("YVR", "Vancouver", 49.3, -123.1),
        ("YYZ", "Toronto", 43.7, -79.4),
        ("ZRH", "Zurich", 47.4, 8.5),
        ("AKL", "Auckland", -36.8, 174.8),
    ];
    SITES.iter().find(|s| s.0 == code).map(|s| (s.1, s.2, s.3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_and_private_addresses_are_not_public() {
        let public = |s: &str| is_public(&s.parse().unwrap());
        for ip in [
            "10.0.0.1",
            "127.0.0.1",
            "198.18.0.7",
            "100.100.1.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(!public(ip), "{ip}");
        }
        for ip in ["8.8.8.8", "104.21.3.4", "100.20.0.1", "2606:4700::1111"] {
            assert!(public(ip), "{ip}");
        }
        assert!(is_local_host("localhost") && is_local_host("192.168.1.5"));
        assert!(!is_local_host("api.example.com"));
    }

    #[test]
    fn both_lookup_formats_are_read() {
        let a = parse_place(&json!({"ip":"1.2.3.4","city":"Tokyo","country":"Japan","latitude":"35.6","longitude":"139.7","organization_name":"Sakura"})).unwrap();
        let b = parse_place(&json!({"success":true,"city":"Tokyo","country":"Japan","latitude":35.6,"longitude":139.7,"connection":{"org":"Sakura"}})).unwrap();
        assert_eq!(
            (a.lat, a.lon, a.org.as_str()),
            (b.lat, b.lon, b.org.as_str())
        );
        assert!(parse_place(&json!({"success":false})).is_none());
    }

    #[test]
    fn cloudflare_trace() {
        assert_eq!(
            parse_trace("fl=1f2\nh=x\ncolo=SIN\nloc=PK\n").as_deref(),
            Some("SIN")
        );
        assert_eq!(parse_trace("<html>colo=SIN</html>"), None);
        assert_eq!(cloudflare_city("SIN").unwrap().0, "Singapore");
    }
}
