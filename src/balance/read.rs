//! Where each provider tells what is left, and how to read its answer.
//!
//! A key only goes to the provider it belongs to: hosts are compared whole, over HTTPS,
//! and anything else is asked at the address the user typed in.

use reqwest::Url;
use serde::Serialize;
use serde_json::Value;

/// One-API and New API count in units; this many make one dollar.
const UNITS_PER_USD: f64 = 500_000.0;
const HOUR: i64 = 3_600;
const DAY: i64 = 24 * HOUR;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Amount {
    pub left: f64,
    pub total: Option<f64>,
    pub currency: String,
}

/// A part of a plan that fills up again, such as "5 hours" or "Week".
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Window {
    pub name: String,
    /// 0 to 100.
    pub left: f64,
    /// Seconds since 1970.
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Found {
    pub plan: Option<String>,
    pub amounts: Vec<Amount>,
    pub windows: Vec<Window>,
}

impl Found {
    fn money(left: f64, total: Option<f64>, currency: &str) -> Option<Self> {
        let amounts = vec![Amount {
            left,
            total,
            currency: currency.into(),
        }];
        Some(Self {
            amounts,
            ..Self::default()
        })
    }

    fn quota(windows: Vec<Window>) -> Option<Self> {
        (!windows.is_empty()).then(|| Self {
            windows,
            ..Self::default()
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Auth {
    Bearer,
    /// The key alone, as Zhipu wants it.
    Plain,
}

/// One address to try. The first answer that `read` understands wins.
pub struct Ask {
    pub url: String,
    pub auth: Auth,
    pub read: fn(&Value) -> Option<Found>,
}

fn ask(url: impl Into<String>, read: fn(&Value) -> Option<Found>) -> Ask {
    Ask {
        url: url.into(),
        auth: Auth::Bearer,
        read,
    }
}

/// The addresses of a provider Exo knows, or None for any other.
pub fn known(base_url: &str) -> Option<Vec<Ask>> {
    let url = Url::parse(base_url.trim()).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let (host, path) = (url.host_str()?, url.path());
    let at = |path: &str, read| ask(format!("https://{host}{path}"), read);
    let plain = |path: &str, read| Ask {
        auth: Auth::Plain,
        ..at(path, read)
    };
    const GLM_PLAN: &str = "/api/monitor/usage/quota/limit";
    const GLM_MONEY: &str = "/api/biz/account/query-customer-account-report";
    const MINIMAX: &str = "/v1/api/openplatform/coding_plan/remains";
    Some(match host {
        "api.deepseek.com" => vec![at("/user/balance", deepseek)],
        "openrouter.ai" => vec![
            at("/api/v1/credits", credits),
            at("/api/v1/key", openrouter_key),
        ],
        "api.siliconflow.cn" => vec![at("/v1/user/info", |v| siliconflow(v, "CNY"))],
        "api.siliconflow.com" => vec![at("/v1/user/info", |v| siliconflow(v, "USD"))],
        "api.moonshot.cn" => vec![at("/v1/users/me/balance", |v| moonshot(v, "CNY"))],
        "api.moonshot.ai" => vec![at("/v1/users/me/balance", |v| moonshot(v, "USD"))],
        "api.novita.ai" => vec![at("/v3/user/balance", novita)],
        "api.stepfun.com" | "api.stepfun.ai" if within(path, "/step_plan") => {
            vec![at("/step_plan/v1/usage", step_plan)]
        }
        "api.stepfun.com" => vec![at("/v1/accounts", |v| {
            Found::money(num(&v["balance"])?, None, "CNY")
        })],
        "api.xiaomimimo.com" => vec![at("/v1/platform/balance", mimo)],
        "token-plan-cn.xiaomimimo.com" => vec![at("/v1/platform/token_plan", mimo_plan)],
        "api.kimi.com" | "api.kimi.ai" if within(path, "/coding") => {
            vec![at("/coding/v1/usages", kimi)]
        }
        "open.bigmodel.cn" => vec![
            plain(GLM_PLAN, glm_plan),
            plain(GLM_MONEY, |v| glm_money(v, "CNY")),
        ],
        "api.z.ai" => vec![
            plain(GLM_PLAN, glm_plan),
            plain(GLM_MONEY, |v| glm_money(v, "USD")),
        ],
        "api.minimax.io" => vec![at(MINIMAX, minimax)],
        // Do not transfer an API key between a vendor's old and new domains.
        "api.minimax.cn" | "api.minimaxi.com" => vec![at(MINIMAX, minimax)],
        "opencode.ai" if within(path, "/inference/go") || within(path, "/zen/go") => {
            vec![at("/inference/go/v1/usage", opencode)]
        }
        "ollama.com" => vec![at("/api/balance", ollama)],
        _ => return None,
    })
}

/// Relays run one of a few programs. Each has its own address for this.
pub fn relay(base_url: &str) -> Vec<Ask> {
    let base = base_url.trim().trim_end_matches('/');
    let root = ["/v1", "/v1beta", "/anthropic"]
        .iter()
        .find_map(|end| base.strip_suffix(end))
        .unwrap_or(base);
    vec![
        ask(format!("{root}/v1/usage"), sub2api),
        ask(format!("{root}/api/usage/token/"), new_api),
        ask(format!("{root}/v1/credits"), credits),
        ask(format!("{root}/user/balance"), deepseek),
        ask(format!("{root}/v1/dashboard/billing/credit_grants"), grants),
        ask(format!("{root}/api/user/self"), one_api_user),
    ]
}

pub fn chatgpt() -> Vec<Ask> {
    vec![ask("https://chatgpt.com/backend-api/wham/usage", codex)]
}

pub fn claude() -> Vec<Ask> {
    vec![ask(
        "https://api.anthropic.com/api/oauth/usage",
        claude_plan,
    )]
}

fn within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Providers write numbers as 12.5 or as "12.5".
fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Seconds or milliseconds since 1970, or a date. 0 and below mean "not started".
fn time(v: &Value) -> Option<i64> {
    const FIRST_MILLIS: i64 = 1_000_000_000_000;
    if let Some(n) = v.as_i64() {
        return (n > 0).then_some(if n < FIRST_MILLIS { n } else { n / 1000 });
    }
    let s = v.as_str()?.trim();
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.timestamp())
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
                .map(|t| t.and_utc().timestamp())
                .ok()
        })
}

fn window(name: &str, used: Option<f64>, resets: &Value) -> Option<Window> {
    Some(Window {
        name: name.into(),
        left: (100.0 - used?).clamp(0.0, 100.0),
        resets_at: time(resets),
    })
}

fn share(used: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| used / total * 100.0)
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

/// Several currencies: the ones with money in them, or all when there is none.
fn wallets(all: Vec<Amount>) -> Option<Found> {
    let full: Vec<Amount> = all.iter().filter(|a| a.left > 0.0).cloned().collect();
    let amounts = if full.is_empty() { all } else { full };
    (!amounts.is_empty()).then(|| Found {
        amounts,
        ..Found::default()
    })
}

fn deepseek(v: &Value) -> Option<Found> {
    let one = |i: &Value| {
        Some(Amount {
            left: num(&i["total_balance"])?,
            total: None,
            currency: text(&i["currency"]).unwrap_or("CNY".into()),
        })
    };
    wallets(list(&v["balance_infos"]).filter_map(one).collect())
}

fn mimo(v: &Value) -> Option<Found> {
    let one = |i: &Value| {
        let left = num(&i["total_available"])? - num(&i["frozen_balance"]).unwrap_or(0.0);
        Some(Amount {
            left,
            total: None,
            currency: text(&i["currency"]).unwrap_or("CNY".into()),
        })
    };
    wallets(list(&v["balance_infos"]).filter_map(one).collect())
}

fn credits(v: &Value) -> Option<Found> {
    let total = num(&v["data"]["total_credits"])?;
    Found::money(total - num(&v["data"]["total_usage"])?, Some(total), "USD")
}

/// Keys that may not see the account still know their own limit, if they have one.
fn openrouter_key(v: &Value) -> Option<Found> {
    let data = &v["data"];
    Found::money(num(&data["limit_remaining"])?, num(&data["limit"]), "USD")
}

fn siliconflow(v: &Value, currency: &str) -> Option<Found> {
    Found::money(num(&v["data"]["totalBalance"])?, None, currency)
}

fn moonshot(v: &Value, currency: &str) -> Option<Found> {
    Found::money(num(&v["data"]["available_balance"])?, None, currency)
}

fn novita(v: &Value) -> Option<Found> {
    const UNITS: f64 = 10_000.0;
    Found::money(num(&v["availableBalance"])? / UNITS, None, "USD")
}

fn glm_money(v: &Value, currency: &str) -> Option<Found> {
    if v["success"] == false {
        return None;
    }
    let data = if v["data"].is_object() { &v["data"] } else { v };
    Found::money(
        num(&data["availableBalance"]).or_else(|| num(&data["balance"]))?,
        None,
        currency,
    )
}

fn glm_plan(v: &Value) -> Option<Found> {
    if v["success"] == false {
        return None;
    }
    let one = |i: &Value| {
        let kind = i["type"].as_str()?;
        if !["TOKENS_LIMIT", "CREDIT_LIMIT"]
            .iter()
            .any(|k| kind.eq_ignore_ascii_case(k))
        {
            return None;
        }
        let name = match i["unit"].as_i64() {
            Some(3) => "5 hours",
            Some(6) => "Week",
            _ => "Plan",
        };
        window(name, num(&i["percentage"]), &i["nextResetTime"])
    };
    let found = Found::quota(list(&v["data"]["limits"]).filter_map(one).collect())?;
    Some(Found {
        plan: text(&v["data"]["level"]),
        ..found
    })
}

fn kimi(v: &Value) -> Option<Found> {
    let part = |name: &str, i: &Value| {
        let (limit, left) = (num(&i["limit"])?, num(&i["remaining"])?);
        window(name, share(limit - left, limit), &i["resetTime"])
    };
    let mut windows: Vec<Window> = list(&v["limits"])
        .filter_map(|i| part("5 hours", &i["detail"]))
        .collect();
    windows.extend(part("Week", &v["usage"]));
    let fields = [
        ("limit_5h", "5 hours"),
        ("limit_7d", "Week"),
        ("limit_month_total", "Month"),
        ("limit_month_code", "Month, code"),
    ];
    for (field, name) in fields {
        let i = &v["usages"][field];
        if !windows.iter().any(|w| w.name == name) {
            windows.extend(window(
                name,
                num(&i["used_ratio"]).map(|r| r * 100.0),
                &i["reset_time"],
            ));
        }
    }
    Found::quota(windows)
}

fn minimax(v: &Value) -> Option<Found> {
    if v["base_resp"]["status_code"]
        .as_i64()
        .is_some_and(|code| code != 0)
    {
        return None;
    }
    let i = list(&v["model_remains"]).find(|i| i["model_name"] == "general")?;
    let used = |field: &str| num(&i[field]).map(|left| 100.0 - left);
    let mut windows = Vec::new();
    windows.extend(window(
        "5 hours",
        used("current_interval_remaining_percent"),
        &i["end_time"],
    ));
    // Other values mean that this plan has no weekly limit.
    if matches!(i["current_weekly_status"].as_i64(), Some(1 | 2)) {
        windows.extend(window(
            "Week",
            used("current_weekly_remaining_percent"),
            &i["weekly_end_time"],
        ));
    }
    Found::quota(windows)
}

fn opencode(v: &Value) -> Option<Found> {
    let part = |(field, name)| {
        let i = &v["usage"][field];
        window(name, num(&i["percent"]), &i["resetsAt"])
    };
    Found::quota(
        [
            ("rolling", "5 hours"),
            ("weekly", "Week"),
            ("monthly", "Month"),
        ]
        .into_iter()
        .filter_map(part)
        .collect(),
    )
}

fn ollama(v: &Value) -> Option<Found> {
    let i = &v["included"];
    if let (Some(left), Some(total)) = (num(&i["balance_usd"]), num(&i["allowance_usd"])) {
        return Found::quota(
            window("Month", share(total - left, total), &i["period"]["until"])
                .into_iter()
                .collect(),
        );
    }
    let part = |(field, name)| {
        window(
            name,
            num(&i[field]["remaining_percent"]).map(|left| 100.0 - left),
            &i[field]["resets_at"],
        )
    };
    Found::quota(
        [("session", "5 hours"), ("weekly", "Week")]
            .into_iter()
            .filter_map(part)
            .collect(),
    )
}

fn mimo_plan(v: &Value) -> Option<Found> {
    let quota = &v["quota"];
    let total = num(&quota["total_credits"])?;
    let used =
        num(&quota["used_credits"]).or_else(|| Some(total - num(&quota["remaining_credits"])?))?;
    Found::quota(
        window("Plan", share(used, total), &v["period"]["end_at"])
            .into_iter()
            .collect(),
    )
}

fn step_plan(v: &Value) -> Option<Found> {
    let quota = &v["quota"];
    let named = |id: &Value| match id.as_str()? {
        "five_hour" => Some("5 hours"),
        "weekly" => Some("Week"),
        _ => None,
    };
    let windows = list(&quota["windows"])
        .filter(|w| w["limited"] == true)
        .filter_map(|w| {
            window(
                named(&w["id"])?,
                num(&w["used_percent"]),
                &w["resets_at_ms"],
            )
        })
        .collect();
    let found = Found::quota(windows)?;
    Some(Found {
        plan: text(&v["plan"]["name"]),
        ..found
    })
}

fn sub2api(v: &Value) -> Option<Found> {
    if v["isValid"] == false {
        return None;
    }
    let quota = &v["quota"];
    let total = num(&quota["limit"]).filter(|n| *n > 0.0);
    let currency = text(&v["unit"])
        .or_else(|| text(&quota["unit"]))
        .unwrap_or("USD".into());
    // -1 means that there is no limit.
    let left = num(&v["remaining"])
        .filter(|n| *n >= 0.0)
        .or_else(|| Some(total? - num(&quota["used"])?))?;
    let found = Found::money(left, total, &currency)?;
    Some(Found {
        plan: text(&v["planName"]),
        ..found
    })
}

fn new_api(v: &Value) -> Option<Found> {
    let data = &v["data"];
    let units = |v: &Value| num(v).map(|n| n / UNITS_PER_USD);
    if let Some(left) = units(&data["user_quota"]["total_available"]) {
        return Found::money(left, None, "USD");
    }
    if data["unlimited_quota"] != false {
        return None;
    }
    Found::money(
        units(&data["total_available"])?,
        units(&data["total_granted"]),
        "USD",
    )
}

fn grants(v: &Value) -> Option<Found> {
    Found::money(num(&v["total_available"])?, num(&v["total_granted"]), "USD")
}

fn one_api_user(v: &Value) -> Option<Found> {
    Found::money(num(&v["data"]["quota"])? / UNITS_PER_USD, None, "USD")
}

fn codex(v: &Value) -> Option<Found> {
    let limit = &v["rate_limit"];
    let part = |i: &Value| {
        let name = match i["limit_window_seconds"].as_i64() {
            Some(604_800) => "Week".to_owned(),
            Some(s) if s >= DAY => format!("{} days", s / DAY),
            Some(s) if s >= HOUR => format!("{} hours", s / HOUR),
            _ => "Plan".to_owned(),
        };
        window(&name, num(&i["used_percent"]), &i["reset_at"])
    };
    let windows = [&limit["primary_window"], &limit["secondary_window"]]
        .into_iter()
        .filter_map(part)
        .collect();
    let found = Found::quota(windows)?;
    Some(Found {
        plan: text(&v["plan_type"]),
        ..found
    })
}

fn claude_plan(v: &Value) -> Option<Found> {
    let fields = [
        ("five_hour", "5 hours"),
        ("seven_day", "Week"),
        ("seven_day_opus", "Week, Opus"),
        ("seven_day_sonnet", "Week, Sonnet"),
    ];
    let part = |(field, name)| window(name, num(&v[field]["utilization"]), &v[field]["resets_at"]);
    Found::quota(fields.into_iter().filter_map(part).collect())
}
