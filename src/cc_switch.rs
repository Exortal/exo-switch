//! Import providers from CC Switch (<https://github.com/farion1231/cc-switch>).
//!
//! Two layouts are read, and neither needs SQLite:
//!
//! * the SQL backup CC Switch writes under *Settings -> Data -> Export SQL
//!   Backup*, where the `providers` and `provider_endpoints` tables arrive as
//!   `INSERT` statements holding literal values;
//! * the JSON `config.json` CC Switch kept in `~/.cc-switch` until v3.10, and
//!   the JSON exports from the same era.
//!
//! Mapping rule: a field CC Switch has no counterpart for gets the Exo Switch
//! default, and a CC Switch field Exo Switch has no place for is dropped. Only
//! the base URL, API keys, wire protocol, default model, static headers and
//! alternate endpoints are carried over.

use crate::config::{
    derive_name_from_url, extract_host, get_user_env_var, normalize_base_url_with,
    resolve_provider_display_name, slugify_provider_id, ProviderEntry, ProxyConfig,
    DEFAULT_URL_SUFFIX,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// One CC Switch provider, normalised across the SQL and JSON layouts.
#[derive(Debug, Clone)]
pub struct CcProvider {
    /// CC Switch app type, lowercased: "codex", "claude", "opencode", "gemini", ...
    pub app: String,
    pub id: String,
    pub name: String,
    /// `settings_config`, parsed.
    pub settings: Value,
    /// `meta`, parsed.
    pub meta: Value,
    /// Alternate endpoint URLs, the ones CC Switch speed-tests.
    pub endpoints: Vec<String>,
    /// The provider CC Switch currently has active for its app.
    pub is_current: bool,
}

/// Reads every provider in a CC Switch SQL backup or JSON config file.
pub fn read(text: &str) -> Result<Vec<CcProvider>, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.starts_with('{') || text.starts_with('[') {
        let doc: Value =
            serde_json::from_str(text).map_err(|_| "That file is not valid JSON.".to_string())?;
        let list = providers_from_json(&doc);
        if list.is_empty() {
            return Err("No CC Switch providers found in that JSON file.".to_string());
        }
        Ok(list)
    } else if text.to_ascii_lowercase().contains("insert into") {
        parse_sql_dump(text)
    } else {
        Err("Not a CC Switch file: pick an SQL backup or a config.json export.".to_string())
    }
}

// ---------------------------------------------------------------------------
// Reading a SQL backup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum SqlValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl SqlValue {
    fn text(&self) -> Option<&str> {
        match self {
            SqlValue::Text(s) => Some(s.as_str()),
            SqlValue::Blob(b) => Some(std::str::from_utf8(b).unwrap_or("")),
            _ => None,
        }
    }

    fn flag(&self) -> bool {
        match self {
            SqlValue::Integer(i) => *i != 0,
            SqlValue::Real(f) => *f != 0.0,
            SqlValue::Text(s) => s == "1" || s.eq_ignore_ascii_case("true"),
            SqlValue::Blob(b) => !b.is_empty(),
            SqlValue::Null => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// Bare keyword, identifier or numeric literal.
    Word(String),
    /// `"ident"`, `` `ident` `` or `[ident]`.
    Quoted(String),
    /// `'text'`
    Str(String),
    /// `X'hex'`
    Blob(Vec<u8>),
    Punct(char),
}

impl Tok {
    fn is_word(&self, word: &str) -> bool {
        matches!(self, Tok::Word(w) if w.eq_ignore_ascii_case(word))
    }

    /// The identifier a `Word` or `Quoted` token names.
    fn ident(&self) -> Option<&str> {
        match self {
            Tok::Word(w) | Tok::Quoted(w) => Some(w.as_str()),
            _ => None,
        }
    }
}

/// Tokenises the SQL an SQLite dump is written in. Anything unknown comes back
/// as punctuation, so statements the reader does not care about are still
/// stepped over safely.
struct Lexer<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn ahead(&self, s: &str) -> bool {
        self.src[self.pos..].starts_with(s)
    }

    fn next(&mut self) -> Option<Tok> {
        loop {
            match self.peek()? {
                c if c.is_whitespace() => {
                    self.bump();
                }
                '-' if self.ahead("--") => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.bump();
                    }
                }
                '/' if self.ahead("/*") => {
                    self.bump();
                    self.bump();
                    while self.peek().is_some() && !self.ahead("*/") {
                        self.bump();
                    }
                    self.bump();
                    self.bump();
                }
                '\'' => return self.string().map(Tok::Str),
                'x' | 'X' if self.ahead("x'") || self.ahead("X'") => {
                    return self.blob().map(Tok::Blob)
                }
                '"' => return self.delimited('"', "\"\"").map(Tok::Quoted),
                '`' => return self.delimited('`', "").map(Tok::Quoted),
                '[' => return self.delimited(']', "").map(Tok::Quoted),
                c if c.is_ascii_alphanumeric() || c == '_' || c == '$' => {
                    let mut word = String::new();
                    while let Some(c) = self.peek() {
                        // A dot joins a numeric literal (`9.0e999`) but never a
                        // qualified name (`schema.table`).
                        let decimal = c == '.'
                            && word.ends_with(|w: char| w.is_ascii_digit())
                            && self.src[self.pos + 1..]
                                .chars()
                                .next()
                                .is_some_and(|n| n.is_ascii_digit());
                        if c.is_ascii_alphanumeric() || c == '_' || c == '$' || decimal {
                            word.push(c);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    return Some(Tok::Word(word));
                }
                c => {
                    self.bump();
                    return Some(Tok::Punct(c));
                }
            }
        }
    }

    /// A `'...'` literal; `''` is an escaped quote.
    fn string(&mut self) -> Option<String> {
        self.bump();
        let mut out = String::new();
        loop {
            match self.bump()? {
                '\'' => match self.peek() {
                    Some('\'') => {
                        self.bump();
                        out.push('\'');
                    }
                    _ => return Some(out),
                },
                c => out.push(c),
            }
        }
    }

    /// An `X'hex'` blob literal.
    fn blob(&mut self) -> Option<Vec<u8>> {
        self.bump();
        self.bump();
        let mut hex = String::new();
        while let Some(c) = self.peek() {
            if c == '\'' {
                self.bump();
                break;
            }
            hex.push(c);
            self.bump();
        }
        let byte = |hi: char, lo: char| Some((hi.to_digit(16)? * 16 + lo.to_digit(16)?) as u8);
        let bytes = hex
            .chars()
            .collect::<Vec<_>>()
            .chunks(2)
            .filter_map(|pair| match pair {
                [hi, lo] => byte(*hi, *lo),
                _ => None,
            })
            .collect();
        Some(bytes)
    }

    /// A quoted identifier closed by `close`, where `escape` is its doubled form.
    fn delimited(&mut self, close: char, escape: &str) -> Option<String> {
        self.bump();
        let mut out = String::new();
        loop {
            if !escape.is_empty() && self.ahead(escape) {
                self.bump();
                self.bump();
                out.push(close);
                continue;
            }
            match self.bump()? {
                c if c == close => return Some(out),
                c => out.push(c),
            }
        }
    }
}

/// One-token-lookahead reader over a dump's tokens.
struct SqlReader<'a> {
    lexer: Lexer<'a>,
    held: Option<Tok>,
}

impl<'a> SqlReader<'a> {
    fn new(sql: &'a str) -> Self {
        SqlReader {
            lexer: Lexer { src: sql, pos: 0 },
            held: None,
        }
    }

    fn peek(&mut self) -> Option<&Tok> {
        if self.held.is_none() {
            self.held = self.lexer.next();
        }
        self.held.as_ref()
    }

    fn next(&mut self) -> Option<Tok> {
        self.held.take().or_else(|| self.lexer.next())
    }

    fn peek_punct(&mut self, c: char) -> bool {
        matches!(self.peek(), Some(Tok::Punct(p)) if *p == c)
    }

    fn peek_word(&mut self, word: &str) -> bool {
        self.peek().is_some_and(|t| t.is_word(word))
    }

    fn eat_punct(&mut self, c: char) -> bool {
        let hit = self.peek_punct(c);
        if hit {
            self.next();
        }
        hit
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let hit = self.peek_word(word);
        if hit {
            self.next();
        }
        hit
    }

    /// Drops what is left of the current statement, its `;` included.
    fn rest_of_statement(&mut self) {
        while let Some(tok) = self.next() {
            if tok == Tok::Punct(';') {
                break;
            }
        }
    }
}

/// A literal from a `VALUES` row. Anything that is not a literal yields `None`.
fn read_value(rd: &mut SqlReader) -> Option<SqlValue> {
    match rd.next()? {
        Tok::Str(s) => Some(SqlValue::Text(s)),
        Tok::Blob(b) => Some(SqlValue::Blob(b)),
        // How the exporter writes text holding NUL bytes or invalid UTF-8.
        Tok::Word(w) if w.eq_ignore_ascii_case("CAST") => {
            if !rd.eat_punct('(') {
                return None;
            }
            let inner = match rd.next()? {
                Tok::Blob(b) => SqlValue::Text(String::from_utf8_lossy(&b).into_owned()),
                Tok::Str(s) => SqlValue::Text(s),
                _ => return None,
            };
            let well_formed = rd.eat_word("AS") && rd.eat_word("TEXT") && rd.eat_punct(')');
            well_formed.then_some(inner)
        }
        Tok::Word(w) if w.eq_ignore_ascii_case("NULL") => Some(SqlValue::Null),
        Tok::Word(w) if w.eq_ignore_ascii_case("TRUE") => Some(SqlValue::Integer(1)),
        Tok::Word(w) if w.eq_ignore_ascii_case("FALSE") => Some(SqlValue::Integer(0)),
        Tok::Word(w) => {
            if let Ok(i) = w.parse::<i64>() {
                Some(SqlValue::Integer(i))
            } else {
                w.parse::<f64>().ok().map(SqlValue::Real)
            }
        }
        Tok::Punct('-') => Some(match read_value(rd)? {
            SqlValue::Integer(i) => SqlValue::Integer(i.checked_neg().unwrap_or(i)),
            SqlValue::Real(f) => SqlValue::Real(-f),
            other => other,
        }),
        Tok::Punct('+') => read_value(rd),
        _ => None,
    }
}

struct Insert {
    table: String,
    columns: Option<Vec<String>>,
    rows: Vec<Vec<SqlValue>>,
}

/// Reads `INSERT [OR ...] INTO table [(columns)] VALUES (...), ...;` and leaves
/// the reader just past the statement, whatever it found. `Err` means the
/// statement does not have that shape.
fn read_insert(rd: &mut SqlReader) -> Result<Insert, ()> {
    let parsed = read_insert_values(rd);
    rd.rest_of_statement();
    parsed
}

fn read_insert_values(rd: &mut SqlReader) -> Result<Insert, ()> {
    if rd.peek_word("OR") {
        rd.next();
        rd.next();
    }
    if !rd.eat_word("INTO") {
        return Err(());
    }
    let table = rd.next().ok_or(())?.ident().ok_or(())?.to_ascii_lowercase();

    let mut columns = None;
    if rd.peek_punct('(') {
        rd.next();
        let mut names = Vec::new();
        loop {
            names.push(rd.next().ok_or(())?.ident().ok_or(())?.to_ascii_lowercase());
            match rd.next() {
                Some(Tok::Punct(',')) => {}
                Some(Tok::Punct(')')) => break,
                _ => return Err(()),
            }
        }
        columns = Some(names);
    }
    if !rd.eat_word("VALUES") {
        return Err(());
    }

    let mut rows = Vec::new();
    while rd.peek_punct('(') {
        rd.next();
        let mut row = Vec::new();
        loop {
            row.push(read_value(rd).ok_or(())?);
            match rd.next() {
                Some(Tok::Punct(',')) => {}
                Some(Tok::Punct(')')) => break,
                _ => return Err(()),
            }
        }
        rows.push(row);
        if !rd.eat_punct(',') {
            break;
        }
    }
    if rows.is_empty() {
        return Err(());
    }
    Ok(Insert {
        table,
        columns,
        rows,
    })
}

/// Column order declared by `CREATE TABLE [IF NOT EXISTS] name (...)`, for
/// INSERTs that leave the column list out.
fn read_create_table(rd: &mut SqlReader) -> Option<(String, Vec<String>)> {
    while rd.eat_word("TEMP") || rd.eat_word("TEMPORARY") {}
    if !rd.eat_word("TABLE") {
        return None;
    }
    if rd.peek_word("IF") {
        rd.next();
        rd.next();
        rd.next();
    }
    let name = rd.next()?.ident()?.to_ascii_lowercase();
    if !rd.eat_punct('(') {
        return None;
    }

    let mut columns = Vec::new();
    let mut depth = 1usize;
    let mut entry_start = true;
    while let Some(tok) = rd.next() {
        match &tok {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Tok::Punct(',') if depth == 1 => entry_start = true,
            _ if entry_start && depth == 1 => {
                // Table constraints (PRIMARY KEY, FOREIGN KEY, ...) start with a keyword.
                if let Some(id) = tok.ident() {
                    if !matches!(
                        id.to_ascii_uppercase().as_str(),
                        "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "CHECK" | "FOREIGN"
                    ) {
                        columns.push(id.to_ascii_lowercase());
                    }
                }
                entry_start = false;
            }
            _ => {}
        }
    }
    Some((name, columns))
}

/// Physical column order of the tables as CC Switch creates them today, for
/// dumps that say neither in a column list nor a `CREATE TABLE`.
const PROVIDER_COLUMNS: &[&str] = &[
    "id",
    "app_type",
    "name",
    "settings_config",
    "website_url",
    "category",
    "created_at",
    "sort_index",
    "notes",
    "icon",
    "icon_color",
    "meta",
    "is_current",
    "in_failover_queue",
];
const ENDPOINT_COLUMNS: &[&str] = &["id", "provider_id", "app_type", "url", "added_at"];

/// Reads every provider, with its alternate endpoints, out of a CC Switch SQL backup.
pub fn parse_sql_dump(sql: &str) -> Result<Vec<CcProvider>, String> {
    let mut rd = SqlReader::new(sql);
    let mut schemas: HashMap<String, Vec<String>> = HashMap::new();
    let mut provider_rows: Vec<Vec<(String, SqlValue)>> = Vec::new();
    // (provider id, app type, url). The app type is empty for dumps predating it.
    let mut endpoints: Vec<(String, String, String)> = Vec::new();
    let mut statement_start = true;

    while let Some(tok) = rd.next() {
        if tok == Tok::Punct(';') {
            statement_start = true;
            continue;
        }
        let at_start = std::mem::replace(&mut statement_start, false);
        if !at_start {
            continue;
        }
        if tok.is_word("CREATE") {
            if let Some((table, columns)) = read_create_table(&mut rd) {
                schemas.entry(table).or_insert(columns);
            }
            continue;
        }
        if !tok.is_word("INSERT") {
            continue;
        }
        let insert = read_insert(&mut rd);
        statement_start = true;
        let Ok(insert) = insert else {
            continue;
        };

        let columns = |table: &str, known: &[&str]| {
            insert
                .columns
                .clone()
                .or_else(|| schemas.get(table).cloned())
                .unwrap_or_else(|| known.iter().map(|c| c.to_string()).collect())
        };
        if insert.table == "providers" {
            let columns = columns("providers", PROVIDER_COLUMNS);
            provider_rows.extend(
                insert
                    .rows
                    .into_iter()
                    .filter(|row| row.len() == columns.len())
                    .map(|row| columns.iter().cloned().zip(row).collect()),
            );
        } else if insert.table == "provider_endpoints" {
            let columns = columns("provider_endpoints", ENDPOINT_COLUMNS);
            for row in insert.rows {
                if row.len() != columns.len() {
                    continue;
                }
                let cell = |key: &str| {
                    columns
                        .iter()
                        .position(|c| c == key)
                        .and_then(|i| row[i].text().map(str::to_string))
                };
                if let (Some(pid), Some(url)) = (cell("provider_id"), cell("url")) {
                    let app = cell("app_type").unwrap_or_default().to_ascii_lowercase();
                    endpoints.push((pid, app, url));
                }
            }
        }
    }

    if provider_rows.is_empty() {
        return Err("No CC Switch providers found in that SQL file.".to_string());
    }
    Ok(provider_rows
        .into_iter()
        .map(|row| {
            let cell = |key: &str| {
                row.iter()
                    .find(|(c, _)| c == key)
                    .and_then(|(_, v)| v.text().map(str::to_string))
            };
            let json = |key: &str| match row.iter().find(|(c, _)| c == key) {
                Some((_, SqlValue::Text(s))) => serde_json::from_str(s).unwrap_or(Value::Null),
                Some((_, SqlValue::Blob(b))) => serde_json::from_slice(b).unwrap_or(Value::Null),
                _ => Value::Null,
            };
            let id = cell("id").unwrap_or_default().trim().to_string();
            let app = cell("app_type")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let meta = json("meta");
            let mut urls: Vec<String> = endpoints
                .iter()
                .filter(|(pid, app_type, _)| {
                    pid == &id && (app_type.is_empty() || app_type == &app)
                })
                .map(|(_, _, url)| url.clone())
                .collect();
            urls.extend(custom_endpoints(&meta));
            CcProvider {
                app,
                id,
                name: cell("name").unwrap_or_default().trim().to_string(),
                settings: json("settings_config"),
                meta,
                endpoints: urls,
                is_current: row.iter().any(|(c, v)| c == "is_current" && v.flag()),
            }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Reading a legacy config.json
// ---------------------------------------------------------------------------

/// Alternate endpoint URLs from `meta.custom_endpoints`, where the list lived
/// before it moved into the `provider_endpoints` table.
fn custom_endpoints(meta: &Value) -> Vec<String> {
    let Some(map) = meta.get("custom_endpoints").and_then(Value::as_object) else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(key, value)| {
            value
                .as_object()
                .and_then(|o| o.get("url"))
                .and_then(Value::as_str)
                .or(Some(key.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .collect()
}

/// Guesses the app from the shape of `settings_config`.
fn infer_app(settings: &Value) -> String {
    if settings.get("auth").is_some() && settings.get("config").is_some() {
        return "codex".into();
    }
    if settings
        .get("env")
        .and_then(Value::as_object)
        .is_some_and(|env| env.keys().any(|k| k.starts_with("ANTHROPIC_")))
    {
        return "claude".into();
    }
    if settings.get("npm").is_some() {
        return "opencode".into();
    }
    String::new()
}

/// One provider of a JSON document; `id` is the map key it was stored under.
fn provider_from_json(id: Option<&str>, p: &Value) -> Option<CcProvider> {
    let settings = match p.get("settingsConfig").or_else(|| p.get("settings_config")) {
        Some(Value::String(text)) => serde_json::from_str(text).ok()?,
        Some(other @ Value::Object(_)) => other.clone(),
        _ => return None,
    };
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| p.get(*k))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let mut out = CcProvider {
        app: text(&["appType", "app_type"])
            .unwrap_or("")
            .to_ascii_lowercase(),
        id: id.or_else(|| text(&["id"])).unwrap_or_default().to_string(),
        name: text(&["name"]).unwrap_or_default().to_string(),
        meta: p.get("meta").cloned().unwrap_or(Value::Null),
        endpoints: Vec::new(),
        is_current: false,
        settings,
    };
    out.endpoints = custom_endpoints(&out.meta);
    if out.app.is_empty() {
        out.app = infer_app(&out.settings);
    }
    Some(out)
}

/// Reads the providers in a `config.json` document, or in a bare array of them.
pub fn providers_from_json(doc: &Value) -> Vec<CcProvider> {
    let mut out = Vec::new();
    let Value::Object(apps) = doc else {
        if let Value::Array(list) = doc {
            out.extend(list.iter().filter_map(|p| provider_from_json(None, p)));
        }
        return out;
    };
    for (app, manager) in apps {
        // `<app>: { providers: { id: provider }, current: id }`
        let (list, current) = match manager {
            Value::Object(m) if m.contains_key("providers") => {
                (m.get("providers"), m.get("current").and_then(Value::as_str))
            }
            // The oldest builds kept a bare array under the app key.
            Value::Array(_) => (Some(manager), None),
            // mcp, prompts, skills, version, ...
            _ => continue,
        };
        match list {
            Some(Value::Object(providers)) => out.extend(providers.iter().filter_map(|(id, p)| {
                let mut c = provider_from_json(Some(id), p)?;
                c.app = app.to_ascii_lowercase();
                c.is_current = current == Some(id.as_str());
                Some(c)
            })),
            Some(Value::Array(providers)) => out.extend(providers.iter().filter_map(|p| {
                let mut c = provider_from_json(None, p)?;
                c.app = app.to_ascii_lowercase();
                c.is_current = current == Some(c.id.as_str());
                Some(c)
            })),
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// CC Switch provider -> Exo Switch provider
// ---------------------------------------------------------------------------

/// Why a provider stayed out of the import.
#[derive(Debug, PartialEq)]
enum Skip {
    /// `settings_config` is missing or not an object.
    UnreadableSettings,
    /// The Codex `config.toml` inside it did not parse.
    UnreadableCodexConfig,
    /// No base URL to route to.
    NoBaseUrl,
    /// The endpoint has a shape Exo Switch cannot call, such as a Claude
    /// provider whose full URL is not a `/messages` one.
    UnsupportedBaseUrl(String),
    /// Nothing to authenticate with: OAuth and sign-in providers keep no static key.
    NoApiKey,
    UnsupportedApp,
    /// A wire format Exo Switch has no protocol mode for.
    UnsupportedFormat(String),
}

impl Skip {
    fn reason(&self) -> String {
        match self {
            Skip::UnreadableSettings => "settings could not be read".into(),
            Skip::UnreadableCodexConfig => "the Codex config.toml did not parse".into(),
            Skip::NoBaseUrl => "no base URL set".into(),
            Skip::UnsupportedBaseUrl(url) => {
                format!("Exo Switch routes base URLs ending in /v1 only (got {url})")
            }
            Skip::NoApiKey => "no API key stored (sign-in providers are not importable)".into(),
            Skip::UnsupportedApp => {
                "only Codex, Claude Code, OpenCode and Gemini CLI providers import".into()
            }
            Skip::UnsupportedFormat(fmt) => {
                format!("{fmt} is not a wire format Exo Switch speaks")
            }
        }
    }
}

/// The slice of a provider that CC Switch knows about.
#[derive(Debug, Default, PartialEq)]
struct Partial {
    base_url: String,
    keys: Vec<String>,
    env_key: String,
    protocol: Option<String>,
    default_model: String,
    extra_headers: BTreeMap<String, String>,
    mirror_urls: Vec<String>,
    /// Set only when the provider's base URL is not a `/v1` one.
    url_suffix: Option<String>,
}

/// `value` when it is a non-empty string.
fn non_empty(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The first non-empty string among `keys`. Presets seed fields like
/// `ANTHROPIC_AUTH_TOKEN` as present-but-empty placeholders, so a plain
/// `.get().or_else()` chain would stop short.
fn first_non_empty(obj: Option<&Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| non_empty(obj.and_then(|o| o.get(*k))))
}

/// String entries of an object shaped `{ "Header": "value" }`.
fn string_pairs(value: Option<&Value>) -> impl Iterator<Item = (String, String)> + '_ {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|t| t.iter())
        .filter_map(|(k, v)| Some((k.trim().to_string(), non_empty(Some(v))?)))
        .filter(|(k, _)| !k.is_empty())
}

/// Lines of `Name: Value`, the format of `ANTHROPIC_CUSTOM_HEADERS`.
fn header_lines(raw: &str) -> impl Iterator<Item = (String, String)> + '_ {
    raw.lines().filter_map(|line| {
        let (k, v) = line.split_once(':')?;
        let (k, v) = (k.trim(), v.trim());
        (!k.is_empty() && !v.is_empty()).then(|| (k.to_string(), v.to_string()))
    })
}

/// `meta.apiFormat`, the upstream's own wire format, as an Exo Switch protocol
/// mode. Unknown formats remain an explicit import error.
fn api_format_protocol(fmt: &str) -> Option<&'static str> {
    match fmt.trim().to_ascii_lowercase().as_str() {
        "anthropic" => Some("anthropic"),
        // "openai" is what CC Switch 3.x wrote for the very same format.
        "openai_chat" | "openai" => Some("chat_completions"),
        "openai_responses" => Some("responses"),
        "gemini" | "gemini_native" | "gemini-native" => Some("gemini"),
        _ => None,
    }
}

/// Codex `wire_api` values, read the way CC Switch reads them.
const CHAT_WIRE_APIS: &[&str] = &[
    "chat",
    "chat_completions",
    "chat-completions",
    "openai_chat",
    "openai-chat",
    "openai_chat_completions",
];
const ANTHROPIC_WIRE_APIS: &[&str] = &[
    "anthropic",
    "anthropic_messages",
    "anthropic-messages",
    "messages",
    "claude",
];
const GEMINI_WIRE_APIS: &[&str] = &[
    "gemini_native",
    "gemini-native",
    "gemini",
    "google_generative_ai",
    "google-generative-ai",
];

/// A `wire_api` as an Exo Switch protocol mode: `None` when it needs no mode
/// of its own, `Err` when Exo Switch cannot speak it at all. `responses` is kept
/// as-is because it means the same thing to both: never bridge elsewhere.
fn wire_api_protocol(wire_api: &str) -> Result<Option<&'static str>, Skip> {
    let w = wire_api.trim().to_ascii_lowercase();
    if CHAT_WIRE_APIS.contains(&w.as_str()) {
        Ok(Some("chat_completions"))
    } else if ANTHROPIC_WIRE_APIS.contains(&w.as_str()) {
        Ok(Some("anthropic"))
    } else if GEMINI_WIRE_APIS.contains(&w.as_str()) {
        Err(Skip::UnsupportedFormat(w))
    } else if w == "responses" {
        Ok(Some("responses"))
    } else {
        Ok(None)
    }
}

/// A string setting of the live `[model_providers.<model_provider>]` table,
/// falling back to the top level. CC Switch never reads a section that is not
/// the active one: it may be a leftover from another provider.
fn live_str<'a>(
    doc: &'a toml::Value,
    active: Option<&'a toml::Value>,
    key: &str,
) -> Option<&'a str> {
    [active.and_then(|t| t.get(key)), doc.get(key)]
        .into_iter()
        .find_map(|v| v.and_then(toml::Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The same lookup for a table setting.
fn live_table<'a>(
    doc: &'a toml::Value,
    active: Option<&'a toml::Value>,
    key: &str,
) -> Option<&'a toml::value::Table> {
    [active.and_then(|t| t.get(key)), doc.get(key)]
        .into_iter()
        .find_map(|v| v.and_then(toml::Value::as_table))
}

/// Codex keeps the key in `auth.OPENAI_API_KEY` and the endpoint inside the
/// TOML text of `config`.
fn from_codex(p: &CcProvider) -> Result<Partial, Skip> {
    let mut out = Partial::default();
    out.keys
        .extend(non_empty(p.settings.pointer("/auth/OPENAI_API_KEY")));

    if let Some(text) = p.settings.get("config").and_then(Value::as_str) {
        let doc: toml::Value = text.parse().map_err(|_| Skip::UnreadableCodexConfig)?;
        let active = doc
            .get("model_provider")
            .and_then(toml::Value::as_str)
            .and_then(|id| doc.get("model_providers").and_then(|m| m.get(id)));

        out.base_url = live_str(&doc, active, "base_url")
            .unwrap_or_default()
            .to_string();
        out.env_key = live_str(&doc, active, "env_key")
            .unwrap_or_default()
            .to_string();
        if let Some(wire_api) = live_str(&doc, active, "wire_api") {
            out.protocol = wire_api_protocol(wire_api)?.map(str::to_string);
        }
        if out.keys.is_empty() {
            out.keys
                .extend(live_str(&doc, active, "experimental_bearer_token").map(str::to_string));
        }
        for (k, v) in live_table(&doc, active, "http_headers")
            .into_iter()
            .flat_map(|t| t.iter())
        {
            if let Some(v) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.extra_headers
                    .insert(k.trim().to_string(), v.to_string());
            }
        }
        // Codex resolves `env_http_headers` from the environment on each request.
        // Exo Switch only stores literal headers, so take their current values.
        for (k, name) in live_table(&doc, active, "env_http_headers")
            .into_iter()
            .flat_map(|t| t.iter())
        {
            let value = name.as_str().map(get_user_env_var).unwrap_or_default();
            if !value.is_empty() {
                out.extra_headers.insert(k.trim().to_string(), value);
            }
        }
        out.default_model = doc
            .get("model")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
            .to_string();
    }
    // With `env_key` set, Codex reads the key from that variable, not from auth.json.
    if out.keys.is_empty() && !out.env_key.is_empty() {
        let from_env = get_user_env_var(&out.env_key);
        if !from_env.is_empty() {
            out.keys.push(from_env);
        }
    }
    if let Some(fmt) = non_empty(p.meta.get("apiFormat")) {
        out.protocol = Some(
            api_format_protocol(&fmt)
                .ok_or_else(|| Skip::UnsupportedFormat(fmt.clone()))?
                .to_string(),
        );
    }
    Ok(out)
}

/// An unset `ANTHROPIC_BASE_URL` means Anthropic's own API.
const CLAUDE_OFFICIAL_BASE_URL: &str = "https://api.anthropic.com";

/// `https://host/v1/messages` -> `https://host`: the part Exo Switch appends
/// its own path to.
fn strip_messages_path(url: &str) -> Option<&str> {
    let trimmed = url.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    ["/v1/messages", "/messages"]
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .map(|head| &trimmed[..head.len()])
}

/// Claude Code keeps everything in an `env` map mirroring `settings.json`.
fn from_claude(p: &CcProvider) -> Result<Partial, Skip> {
    let env = p.settings.get("env");
    let mut out = Partial {
        base_url: non_empty(env.and_then(|e| e.get("ANTHROPIC_BASE_URL")))
            .unwrap_or_else(|| CLAUDE_OFFICIAL_BASE_URL.to_string()),
        keys: first_non_empty(
            env,
            &[
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_API_KEY",
                "OPENROUTER_API_KEY",
                "GOOGLE_API_KEY",
            ],
        )
        .into_iter()
        .collect(),
        default_model: non_empty(env.and_then(|e| e.get("ANTHROPIC_MODEL"))).unwrap_or_default(),
        ..Partial::default()
    };
    if let Some(raw) = env
        .and_then(|e| e.get("ANTHROPIC_CUSTOM_HEADERS"))
        .and_then(Value::as_str)
    {
        out.extra_headers.extend(header_lines(raw));
    }
    if p.meta.get("isFullUrl").and_then(Value::as_bool) == Some(true) {
        // The endpoint is stored whole; Exo Switch appends `/v1/messages` itself.
        out.base_url = strip_messages_path(&out.base_url)
            .ok_or_else(|| Skip::UnsupportedBaseUrl(out.base_url.clone()))?
            .to_string();
    }
    // Claude Code itself only speaks Anthropic Messages; `apiFormat` says when
    // the relay does not.
    out.protocol = Some(
        match non_empty(p.meta.get("apiFormat")) {
            None => "anthropic",
            Some(fmt) => {
                api_format_protocol(&fmt).ok_or_else(|| Skip::UnsupportedFormat(fmt.clone()))?
            }
        }
        .to_string(),
    );
    Ok(out)
}

/// Google's own API, for a Gemini CLI setup that names no other endpoint.
const GOOGLE_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// The versioned path Gemini CLI always puts in front of `models/…`.
const GEMINI_URL_SUFFIX: &str = "/v1beta";

/// Gemini CLI keeps its key and endpoint in an `env` map, like Claude Code.
fn from_gemini(p: &CcProvider) -> Result<Partial, Skip> {
    let env = p.settings.get("env");
    let mut out = Partial {
        base_url: non_empty(env.and_then(|e| e.get("GOOGLE_GEMINI_BASE_URL")))
            .unwrap_or_else(|| GOOGLE_GEMINI_BASE_URL.to_string()),
        keys: first_non_empty(env, &["GEMINI_API_KEY", "GOOGLE_API_KEY"])
            .into_iter()
            .collect(),
        protocol: Some("gemini".to_string()),
        ..Partial::default()
    };
    // A base URL already on a versioned path is whole; any other gets the
    // one Gemini CLI calls.
    let typed = out.base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    if !typed.ends_with("/v1beta") && !typed.ends_with("/v1alpha") {
        out.url_suffix = Some(GEMINI_URL_SUFFIX.to_string());
    }
    Ok(out)
}

/// OpenCode stores `apiKey` as `{env:NAME}`, `{file:path}` or the key itself.
fn resolve_secret(value: Option<String>) -> Option<String> {
    let value = value?;
    if let Some(name) = value
        .strip_prefix("{env:")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        let from_env = get_user_env_var(name.trim());
        return (!from_env.is_empty()).then_some(from_env);
    }
    if value.starts_with("{file:") {
        return None;
    }
    Some(value)
}

/// OpenCode keeps credentials under `options`, and `npm` names the upstream's format.
fn from_opencode(p: &CcProvider) -> Result<Partial, Skip> {
    let options = p.settings.get("options");
    let npm = non_empty(p.settings.get("npm"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    // `@ai-sdk/openai` speaks Responses or Chat depending on the provider id,
    // so leave that choice to Exo Switch's auto mode.
    let protocol = match npm.as_str() {
        "@ai-sdk/openai-compatible" => Some("chat_completions"),
        "@ai-sdk/anthropic" => Some("anthropic"),
        "@ai-sdk/openai" => None,
        other => return Err(Skip::UnsupportedFormat(other.to_string())),
    };
    let mut out = Partial {
        base_url: non_empty(options.and_then(|o| o.get("baseURL"))).unwrap_or_default(),
        keys: resolve_secret(non_empty(options.and_then(|o| o.get("apiKey"))))
            .into_iter()
            .collect(),
        ..Partial::default()
    };
    out.protocol = protocol.map(str::to_string);
    out.extra_headers
        .extend(string_pairs(options.and_then(|o| o.get("headers"))));
    Ok(out)
}

/// Whether an endpoint clearly sits on a path other than `/v1`, such as
/// `https://host/plan/v3`. A bare host does not: `/v1` is simply appended.
fn sits_on_another_path(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower
        .splitn(4, '/')
        .nth(3)
        .is_some_and(|_| !lower.ends_with("/v1"))
}

/// Everything CC Switch knows about one provider, or why it cannot be imported.
fn convert(p: &CcProvider) -> Result<Partial, Skip> {
    if !p.settings.is_object() {
        return Err(Skip::UnreadableSettings);
    }
    let mut out = match p.app.as_str() {
        "codex" => from_codex(p)?,
        "claude" => from_claude(p)?,
        "opencode" => from_opencode(p)?,
        "gemini" => from_gemini(p)?,
        _ => return Err(Skip::UnsupportedApp),
    };
    // What CC Switch's own proxy adds on every route.
    out.extra_headers.extend(string_pairs(
        p.meta.pointer("/localProxyRequestOverrides/headers"),
    ));
    if let Some(ua) = non_empty(p.meta.get("customUserAgent")) {
        out.extra_headers.insert("User-Agent".into(), ua);
    }
    out.extra_headers.retain(|k, v| {
        reqwest::header::HeaderName::from_bytes(k.as_bytes()).is_ok()
            && reqwest::header::HeaderValue::from_str(v).is_ok()
    });

    let mut seen = HashSet::new();
    out.keys
        .retain(|k| !k.trim().is_empty() && seen.insert(k.clone()));
    if out.keys.is_empty() {
        return Err(Skip::NoApiKey);
    }

    // Exo Switch ends every base URL in a suffix, `/v1` by default. Claude Code
    // puts `/v1` in front of its own `/messages`, so the default fits any base
    // URL it has. Codex and OpenCode call `<base_url>/responses` and
    // `/chat/completions` directly: when their base URL is not a `/v1` one, it
    // is kept exactly as written.
    let raw = out.base_url.trim().trim_end_matches('/').to_string();
    if raw.is_empty() {
        return Err(Skip::NoBaseUrl);
    }
    let on_v1 = p.app == "claude" || raw.to_ascii_lowercase().ends_with("/v1");
    let suffix = out.url_suffix.clone().unwrap_or_else(|| {
        if on_v1 {
            DEFAULT_URL_SUFFIX.to_string()
        } else {
            String::new()
        }
    });
    out.url_suffix = (suffix != DEFAULT_URL_SUFFIX).then_some(suffix.clone());
    out.base_url = normalize_base_url_with(&raw, &suffix);
    out.mirror_urls = Vec::new();
    for url in &p.endpoints {
        let raw = url.trim().trim_end_matches('/');
        if on_v1 && p.app != "claude" && sits_on_another_path(raw) {
            continue;
        }
        let normalized = normalize_base_url_with(raw, &suffix);
        if !normalized.is_empty()
            && normalized != out.base_url
            && !out.mirror_urls.contains(&normalized)
        {
            out.mirror_urls.push(normalized);
        }
    }
    Ok(out)
}

impl Partial {
    /// Fills in what CC Switch knows and lets `ProviderEntry`'s serde defaults
    /// supply the rest, exactly as they would for a hand-added provider.
    fn into_entry(self, name: String, host: &str) -> Option<ProviderEntry> {
        let mut fields = Map::new();
        let mut put = |key: &str, value: Value| {
            fields.insert(key.to_string(), value);
        };
        put("name", Value::String(name));
        put("sub", Value::String(format!("{host} - Custom")));
        put("base_url", Value::String(self.base_url));
        if let Some(suffix) = &self.url_suffix {
            put("url_suffix", Value::String(suffix.clone()));
        }
        if !self.env_key.is_empty() {
            put("env_key", Value::String(self.env_key));
        }
        if !self.keys.is_empty() {
            put("keys", json!(self.keys));
        }
        if let Some(protocol) = self.protocol {
            put("protocol", Value::String(protocol));
        }
        if !self.default_model.is_empty() {
            put("default_model", Value::String(self.default_model));
        }
        if !self.extra_headers.is_empty() {
            put("extra_headers", json!(self.extra_headers));
        }
        if !self.mirror_urls.is_empty() {
            put("mirror_urls", json!(self.mirror_urls));
        }
        serde_json::from_value(Value::Object(fields)).ok()
    }
}

// ---------------------------------------------------------------------------
// Merging into Exo Switch's config
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ImportedProvider {
    pub id: String,
    pub name: String,
    /// The CC Switch app the provider came from.
    pub app: String,
}

#[derive(Debug, Serialize)]
pub struct UpdatedProvider {
    pub id: String,
    pub name: String,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct SkippedProvider {
    pub name: String,
    pub app: String,
    pub reason: String,
}

/// Outcome of an import. API keys are never echoed.
#[derive(Debug, Default, Serialize)]
pub struct ImportReport {
    /// Providers created in Exo Switch.
    pub imported: Vec<ImportedProvider>,
    /// Existing providers that only had keys filled in.
    pub updated: Vec<UpdatedProvider>,
    pub skipped: Vec<SkippedProvider>,
    /// Set when Exo Switch had no usable default provider and the import picked one.
    pub default_provider: String,
}

/// A provider id Exo Switch is not using yet, derived from the name the way
/// the dashboard derives it.
fn unique_id(cfg: &ProxyConfig, name: &str, fallback: &str) -> String {
    let base = slugify_provider_id(name);
    let base = if base != "provider" {
        base
    } else {
        slugify_provider_id(fallback)
    };
    let free = |id: &str| !cfg.providers.keys().any(|k| k.eq_ignore_ascii_case(id));
    if free(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}{n}"))
        .find(|id| free(id))
        .unwrap_or(base)
}

/// Whichever app talks to an endpoint most natively goes first, so a relay
/// listed under several apps keeps that app's entry.
fn app_rank(app: &str) -> u8 {
    match app {
        "codex" => 0,
        "claude" => 1,
        "opencode" => 2,
        "gemini" => 3,
        _ => 4,
    }
}

/// Adds every provider that could be converted to `cfg`. One that is already
/// there is left alone, except for receiving keys when it had none.
pub fn merge_into(cfg: &mut ProxyConfig, providers: &[CcProvider]) -> ImportReport {
    let mut report = ImportReport::default();
    let mut ordered: Vec<&CcProvider> = providers.iter().collect();
    ordered.sort_by_key(|p| app_rank(&p.app));

    // Endpoint -> provider id, to tell a new endpoint from one already routed.
    let mut routed: HashMap<String, String> = cfg
        .providers
        .iter()
        .map(|(pid, e)| (e.resolved_base_url(), pid.clone()))
        .filter(|(url, _)| !url.is_empty())
        .collect();
    let mut created: HashSet<String> = HashSet::new();
    let mut active_codex: Option<String> = None;

    for p in ordered {
        let partial = match convert(p) {
            Ok(partial) => partial,
            Err(skip) => {
                report.skipped.push(SkippedProvider {
                    name: if p.name.trim().is_empty() {
                        p.id.trim().to_string()
                    } else {
                        p.name.trim().to_string()
                    },
                    app: p.app.clone(),
                    reason: skip.reason(),
                });
                continue;
            }
        };
        let name = if p.name.trim().is_empty() {
            derive_name_from_url(&partial.base_url)
        } else {
            p.name.trim().to_string()
        };
        let skipped = |report: &mut ImportReport, reason: String| {
            report.skipped.push(SkippedProvider {
                name: name.clone(),
                app: p.app.clone(),
                reason,
            })
        };

        let url = normalize_base_url_with(
            &partial.base_url,
            partial.url_suffix.as_deref().unwrap_or(DEFAULT_URL_SUFFIX),
        );
        if let Some(pid) = routed.get(&url).cloned() {
            if created.contains(&pid) {
                skipped(
                    &mut report,
                    format!("same endpoint already imported as {pid}"),
                );
                continue;
            }
            // Exo Switch already routes this endpoint; only top up missing keys.
            let keyless = cfg
                .providers
                .get(&pid)
                .is_some_and(|e| e.keys.iter().all(|k| k.trim().is_empty()));
            match cfg.providers.get_mut(&pid).filter(|_| keyless) {
                Some(entry) => {
                    report.updated.push(UpdatedProvider {
                        detail: format!("added {} API key(s)", partial.keys.len()),
                        name: resolve_provider_display_name(&pid, Some(entry)),
                        id: pid.clone(),
                    });
                    entry.keys = partial.keys;
                }
                None => skipped(&mut report, format!("already exists as {pid}")),
            }
            continue;
        }

        let id = unique_id(cfg, &name, &p.id);
        let Some(entry) = partial.into_entry(name.clone(), &extract_host(&url)) else {
            skipped(&mut report, "could not be converted".into());
            continue;
        };
        cfg.providers.insert(id.clone(), entry);
        routed.insert(url, id.clone());
        created.insert(id.clone());
        if p.is_current && p.app == "codex" && active_codex.is_none() {
            active_codex = Some(id.clone());
        }
        report.imported.push(ImportedProvider {
            id,
            name,
            app: p.app.clone(),
        });
    }

    if !cfg.providers.contains_key(&cfg.default_provider) {
        // CC Switch's active Codex provider is the closest thing to a default.
        let pick = active_codex.or_else(|| report.imported.first().map(|i| i.id.clone()));
        if let Some(pid) = pick {
            cfg.default_provider = pid.clone();
            report.default_provider = pid;
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(app: &str, settings: Value, meta: Value) -> CcProvider {
        CcProvider {
            app: app.into(),
            id: format!("{app}-1"),
            name: format!("{app} provider"),
            settings,
            meta,
            endpoints: Vec::new(),
            is_current: false,
        }
    }

    fn entry(name: &str, base_url: &str, keys: &[&str]) -> ProviderEntry {
        serde_json::from_value(json!({ "name": name, "base_url": base_url, "keys": keys })).unwrap()
    }

    /// A codex provider whose `config.toml` only differs in its base URL.
    fn codex(name: &str, base_url: &str) -> CcProvider {
        let config = format!(
            "model_provider = \"live\"\nmodel = \"gpt-5.6-sol\"\n[model_providers.live]\nbase_url = {base_url:?}\nwire_api = \"responses\"\n"
        );
        CcProvider {
            name: name.into(),
            ..provider(
                "codex",
                json!({ "auth": { "OPENAI_API_KEY": "test-key-codex-1" }, "config": config }),
                json!({}),
            )
        }
    }

    /// Laid out the way CC Switch's `Export SQL Backup` writes it.
    fn dump() -> String {
        r##"-- CC Switch SQLite 导出
-- 生成时间: 2026-12-23 10:00:00
-- user_version: 42
PRAGMA foreign_keys=OFF;
PRAGMA user_version=42;
BEGIN TRANSACTION;
CREATE TABLE IF NOT EXISTS providers (
                id TEXT NOT NULL,
                app_type TEXT NOT NULL,
                name TEXT NOT NULL,
                settings_config TEXT NOT NULL,
                website_url TEXT,
                category TEXT,
                created_at INTEGER,
                sort_index INTEGER,
                notes TEXT,
                icon TEXT,
                icon_color TEXT,
                meta TEXT NOT NULL DEFAULT '{}',
                is_current BOOLEAN NOT NULL DEFAULT 0,
                in_failover_queue BOOLEAN NOT NULL DEFAULT 0,
                PRIMARY KEY (id, app_type)
            );
CREATE TABLE IF NOT EXISTS provider_endpoints (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                provider_id TEXT NOT NULL,
                app_type TEXT NOT NULL,
                url TEXT NOT NULL,
                added_at INTEGER,
                FOREIGN KEY (provider_id, app_type) REFERENCES providers(id, app_type) ON DELETE CASCADE
            );
INSERT INTO "providers" ("id", "app_type", "name", "settings_config", "website_url", "category", "created_at", "sort_index", "notes", "icon", "icon_color", "meta", "is_current", "in_failover_queue") VALUES ('relay', 'codex', 'Relay', '{"auth":{"OPENAI_API_KEY":"test-key-codex-1"},"config":"model_provider = \"custom\"\nmodel = \"gpt-5.6-sol\"\n\n[model_providers.custom]\nname = \"Relay\"\nbase_url = \"https://relay.example.com/v1\"\nwire_api = \"responses\"\n"}', NULL, 'aggregator', 1700000000000, 0, 'it''s "quoted"; INSERT INTO "providers" VALUES (1); -- not a statement', NULL, '#00A67E', '{"apiFormat":"openai_chat"}', 1, 0),('claude-relay', 'claude', 'Claude Relay', '{"env":{"ANTHROPIC_BASE_URL":"https://claude-relay.example.com","ANTHROPIC_AUTH_TOKEN":"test-key-claude-1","ANTHROPIC_MODEL":"glm-5.3-flash"}}', NULL, NULL, NULL, NULL, NULL, NULL, NULL, '{"apiFormat":"anthropic","custom_endpoints":{"https://claude-relay.example.com/legacy":{"url":"https://claude-relay.example.com/legacy","addedAt":1}}}', 0, 0);
INSERT INTO "providers" ("id", "app_type", "name", "settings_config", "website_url", "category", "created_at", "sort_index", "notes", "icon", "icon_color", "meta", "is_current", "in_failover_queue") VALUES ('broken', 'gemini', 'Broken', CAST(X'7B22656E76223A2278227D' AS TEXT), NULL, NULL, NULL, NULL, NULL, NULL, NULL, '{}', 0, 0);
INSERT INTO "provider_endpoints" ("id", "provider_id", "app_type", "url", "added_at") VALUES (1, 'relay', 'codex', 'https://mirror.example.com/v1', 1700000000000);
INSERT INTO "provider_endpoints" ("id", "provider_id", "app_type", "url", "added_at") VALUES (2, 'claude-relay', 'claude', 'https://claude-relay.example.com/backup', 1700000000000);
INSERT INTO "proxy_request_logs" ("id", "body") VALUES ('log-1', '{"prompt":"INSERT INTO providers VALUES (''x'', ''y'');"}');
UPDATE provider_endpoints SET url = 'https://never.example.com/v1' WHERE provider_id = 'relay';
COMMIT;
PRAGMA foreign_keys=ON;
"##
        .to_string()
    }

    #[test]
    fn sql_backup_is_read_with_its_endpoints() {
        let list = parse_sql_dump(&dump()).expect("the dump parses");
        let of = |app: &str| list.iter().find(|p| p.app == app).expect(app);
        let relay = of("codex");
        assert_eq!((relay.id.as_str(), relay.name.as_str()), ("relay", "Relay"));
        assert_eq!(relay.settings["auth"]["OPENAI_API_KEY"], "test-key-codex-1");
        assert_eq!(relay.meta["apiFormat"], "openai_chat");
        assert!(relay.is_current);
        assert_eq!(relay.endpoints, ["https://mirror.example.com/v1"]);
        let claude = of("claude");
        assert!(!claude.is_current);
        // Endpoints come from the table, and from `meta` in older rows.
        assert_eq!(
            claude.endpoints,
            [
                "https://claude-relay.example.com/backup",
                "https://claude-relay.example.com/legacy",
            ]
        );
        // CAST(X'..' AS TEXT) is how the exporter writes text it cannot quote.
        assert_eq!(of("gemini").settings, json!({ "env": "x" }));
        assert_eq!(
            list.len(),
            3,
            "log rows, UPDATEs and quoted text inside values are not providers"
        );
    }

    #[test]
    fn inserts_without_a_column_list_follow_the_declared_order() {
        // How sqlite3's own `.dump` spells it, with the columns in another order.
        let sql = r#"
CREATE TABLE providers (id TEXT NOT NULL, notes TEXT, settings_config TEXT NOT NULL, app_type TEXT NOT NULL, name TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}');
INSERT INTO providers VALUES('p1','note','{"env":{"ANTHROPIC_AUTH_TOKEN":"test-key-claude-1","ANTHROPIC_BASE_URL":"https://a.example.com"}}','claude','A','{}');
INSERT INTO providers(id, app_type, name, settings_config) VALUES ('p2', 'opencode', 'B', '{"npm":"@ai-sdk/openai-compatible","options":{"apiKey":"test-key-opencode-1","baseURL":"https://b.example.com/v1"}}');
"#;
        let list = parse_sql_dump(sql).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].app, "claude", "the CREATE TABLE order decides");
        assert_eq!(list[0].name, "A");
        assert_eq!(list[1].settings["npm"], "@ai-sdk/openai-compatible");
        assert_eq!(list[1].meta, Value::Null, "a column the dump lacks is null");
    }

    #[test]
    fn a_bare_insert_falls_back_to_the_current_column_layout() {
        let sql = r#"insert into providers values('p1','codex','A','{"auth":{"OPENAI_API_KEY":"test-key-codex-1"}}',NULL,NULL,NULL,NULL,NULL,NULL,NULL,'{}',1,0);"#;
        let list = parse_sql_dump(sql).unwrap();
        assert_eq!(
            (
                list[0].app.as_str(),
                list[0].name.as_str(),
                list[0].is_current
            ),
            ("codex", "A", true)
        );
    }

    #[test]
    fn legacy_config_json_is_read_for_every_app() {
        let doc = json!({
            "version": 2,
            "claude": { "current": "c1", "providers": {
                "c1": { "name": "Claude One", "settingsConfig": { "env": {} },
                        "meta": { "custom_endpoints": { "https://claude.example.com/backup": { "url": "https://claude.example.com/backup", "addedAt": 1 } } } },
                "c2": { "name": "Claude Two", "settingsConfig": { "env": {} } }
            } },
            "codex": { "current": "x1", "providers": [ { "id": "x1", "name": "Codex One", "settingsConfig": { "auth": {}, "config": "" } } ] },
            "opencode": { "providers": { "o1": { "name": "OpenCode One", "settingsConfig": { "npm": "@ai-sdk/openai-compatible", "options": {} } } } },
            "gemini": { "providers": {} },
            "mcp": { "servers": { "s": { "name": "not a provider" } } },
            "prompts": { "claude": { "prompts": { "p": { "name": "not one either" } } } }
        });
        let list = providers_from_json(&doc);
        let names: Vec<&str> = list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["Claude One", "Claude Two", "Codex One", "OpenCode One"]
        );
        let one = &list[0];
        assert_eq!(
            (one.id.as_str(), one.app.as_str(), one.is_current),
            ("c1", "claude", true)
        );
        assert_eq!(one.endpoints, ["https://claude.example.com/backup"]);
        assert!(!list[1].is_current);
        assert_eq!((list[2].id.as_str(), list[2].is_current), ("x1", true));
        assert_eq!(list[3].app, "opencode");

        // A bare array of providers names its app per entry, or leaves it to the shape.
        let bare = json!([
            { "name": "C", "appType": "codex", "settingsConfig": { "auth": {}, "config": "" } },
            { "name": "L", "settingsConfig": { "env": { "ANTHROPIC_BASE_URL": "https://x.example.com" } } },
            { "name": "no settings" }
        ]);
        let list = providers_from_json(&bare);
        assert_eq!(
            list.iter().map(|p| p.app.as_str()).collect::<Vec<_>>(),
            ["codex", "claude"]
        );
    }

    const CODEX_CONFIG: &str = "model_provider = \"live\"\nmodel = \"gpt-5.6-sol\"\n\n[model_providers.live]\nname = \"Live\"\nbase_url = \"https://live.example.com/v1/\"\nwire_api = \"responses\"\nhttp_headers = { \"X-Title\" = \"Exo\" }\nenv_http_headers = { \"X-Tenant\" = \"EXO_IMPORT_TEST_TENANT\" }\n\n[model_providers.leftover]\nbase_url = \"https://leftover.example.com/v1\"\n";

    #[test]
    fn codex_provider_carries_what_both_apps_know() {
        std::env::set_var("EXO_IMPORT_TEST_TENANT", "acme");
        let p = provider(
            "codex",
            json!({ "auth": { "OPENAI_API_KEY": " test-key-codex-1 " }, "config": CODEX_CONFIG }),
            json!({}),
        );
        let out = convert(&p).unwrap();
        // Only the active `[model_providers.*]` section counts.
        assert_eq!(out.base_url, "https://live.example.com/v1");
        assert_eq!(out.keys, ["test-key-codex-1"]);
        assert_eq!(out.protocol.as_deref(), Some("responses"));
        assert_eq!(out.default_model, "gpt-5.6-sol");
        assert_eq!(out.env_key, "");
        assert_eq!(
            out.extra_headers,
            BTreeMap::from([
                ("X-Title".to_string(), "Exo".to_string()),
                ("X-Tenant".to_string(), "acme".to_string()),
            ])
        );
        assert!(out.mirror_urls.is_empty());
    }

    #[test]
    fn codex_api_format_wins_and_env_key_can_supply_the_key() {
        std::env::set_var("EXO_IMPORT_TEST_CODEX_KEY", "test-key-from-env");
        let config = "model_provider = \"live\"\n[model_providers.live]\nbase_url = \"https://live.example.com/v1\"\nwire_api = \"chat\"\nenv_key = \"EXO_IMPORT_TEST_CODEX_KEY\"\n";
        let p = CcProvider {
            meta: json!({ "apiFormat": "openai_responses" }),
            ..provider("codex", json!({ "auth": {}, "config": config }), json!({}))
        };
        let out = convert(&p).unwrap();
        assert_eq!(out.keys, ["test-key-from-env"]);
        assert_eq!(out.env_key, "EXO_IMPORT_TEST_CODEX_KEY");
        assert_eq!(out.protocol.as_deref(), Some("responses"));
    }

    #[test]
    fn claude_provider_defaults_to_anthropic_and_keeps_its_endpoint_shape() {
        let official = provider(
            "claude",
            json!({ "env": { "ANTHROPIC_AUTH_TOKEN": "", "ANTHROPIC_API_KEY": "test-key-claude-1" } }),
            json!({}),
        );
        let out = convert(&official).unwrap();
        assert_eq!(out.base_url, "https://api.anthropic.com/v1");
        assert_eq!(out.protocol.as_deref(), Some("anthropic"));
        assert_eq!(out.keys, ["test-key-claude-1"]);

        let relay = CcProvider {
            endpoints: [
                "https://relay.example.com/backup",
                "https://relay.example.com",
                "https://relay.example.com/backup",
            ]
            .map(str::to_string)
            .to_vec(),
            meta: json!({
                "apiFormat": "openai_chat",
                "customUserAgent": "exo-test",
                "localProxyRequestOverrides": { "headers": { "X-Proxy": "on" } }
            }),
            ..provider(
                "claude",
                json!({ "env": {
                    "ANTHROPIC_BASE_URL": "https://relay.example.com",
                    "ANTHROPIC_AUTH_TOKEN": "test-key-claude-2",
                    "ANTHROPIC_MODEL": "glm-5.3-flash",
                    "ANTHROPIC_CUSTOM_HEADERS": "X-Title: Exo\nbroken line\n: no name"
                } }),
                json!({}),
            )
        };
        let out = convert(&relay).unwrap();
        assert_eq!(out.base_url, "https://relay.example.com/v1");
        // The primary endpoint is not a mirror, and neither is a repeat.
        assert_eq!(out.mirror_urls, ["https://relay.example.com/backup/v1"]);
        assert_eq!(out.default_model, "glm-5.3-flash");
        assert_eq!(out.protocol.as_deref(), Some("chat_completions"));
        assert_eq!(
            out.extra_headers,
            BTreeMap::from([
                ("User-Agent".to_string(), "exo-test".to_string()),
                ("X-Proxy".to_string(), "on".to_string()),
                ("X-Title".to_string(), "Exo".to_string()),
            ])
        );
    }

    #[test]
    fn full_url_claude_endpoints_drop_the_path_exo_switch_appends() {
        let with = |base_url: &str| {
            provider(
                "claude",
                json!({ "env": { "ANTHROPIC_AUTH_TOKEN": "test-key-claude-3", "ANTHROPIC_BASE_URL": base_url } }),
                json!({ "isFullUrl": true }),
            )
        };
        assert_eq!(
            convert(&with("https://relay.example.com/v1/messages"))
                .unwrap()
                .base_url,
            "https://relay.example.com/v1"
        );
        assert_eq!(
            convert(&with("https://relay.example.com/anything/else")),
            Err(Skip::UnsupportedBaseUrl(
                "https://relay.example.com/anything/else".into()
            ))
        );
    }

    #[test]
    fn opencode_provider_resolves_its_key_reference() {
        std::env::set_var("EXO_IMPORT_TEST_KEY", "test-key-opencode-1");
        let with_key = |npm: &str, api_key: &str| {
            provider(
                "opencode",
                json!({ "npm": npm, "options": { "baseURL": "https://relay.example.com/v1", "apiKey": api_key, "headers": { "X-Title": "Exo" } } }),
                json!({}),
            )
        };
        let out = convert(&with_key(
            "@ai-sdk/openai-compatible",
            "{env:EXO_IMPORT_TEST_KEY}",
        ))
        .unwrap();
        assert_eq!(out.keys, ["test-key-opencode-1"]);
        assert_eq!(out.protocol.as_deref(), Some("chat_completions"));
        assert_eq!(out.default_model, "");
        assert_eq!(
            out.extra_headers,
            BTreeMap::from([("X-Title".to_string(), "Exo".to_string())])
        );
        assert_eq!(
            convert(&with_key("@ai-sdk/anthropic", "k"))
                .unwrap()
                .protocol
                .as_deref(),
            Some("anthropic")
        );
        assert_eq!(
            convert(&with_key("@ai-sdk/openai", "k")).unwrap().protocol,
            None
        );
        // A key read from a file is not something Exo Switch can resolve.
        assert_eq!(
            convert(&with_key("@ai-sdk/openai-compatible", "{file:~/secret}")),
            Err(Skip::NoApiKey)
        );
    }

    #[test]
    fn providers_exo_switch_cannot_route_are_skipped_with_the_reason() {
        let with =
            |app: &str, settings: Value, meta: Value| convert(&provider(app, settings, meta));
        // A Claude endpoint stored as a full URL that is no `/messages` one.
        assert_eq!(
            with(
                "claude",
                json!({ "env": { "ANTHROPIC_AUTH_TOKEN": "k", "ANTHROPIC_BASE_URL": "https://relay.example.com" } }),
                json!({ "isFullUrl": true })
            ),
            Err(Skip::UnsupportedBaseUrl("https://relay.example.com".into()))
        );
        assert_eq!(
            with(
                "codex",
                json!({ "auth": { "tokens": { "access_token": "oauth" } } }),
                json!({ "providerType": "codex_oauth" })
            ),
            Err(Skip::NoApiKey)
        );
        assert_eq!(
            with(
                "codex",
                json!({ "auth": { "OPENAI_API_KEY": "k" }, "config": "model_provider =" }),
                json!({})
            ),
            Err(Skip::UnreadableCodexConfig)
        );
        assert_eq!(
            with(
                "codex",
                json!({ "auth": { "OPENAI_API_KEY": "k" } }),
                json!({})
            ),
            Err(Skip::NoBaseUrl)
        );
        assert_eq!(
            with("kimi", json!({ "provider": {} }), json!({})),
            Err(Skip::UnsupportedApp)
        );
        let gemini_format = with(
            "claude",
            json!({ "env": { "ANTHROPIC_AUTH_TOKEN": "k" } }),
            json!({ "apiFormat": "gemini_native" }),
        )
        .unwrap();
        assert_eq!(gemini_format.protocol.as_deref(), Some("gemini"));
        assert_eq!(
            with("opencode", json!({ "npm": "@ai-sdk/google" }), json!({})),
            Err(Skip::UnsupportedFormat("@ai-sdk/google".into()))
        );
        assert_eq!(
            with("claude", Value::Null, json!({})),
            Err(Skip::UnreadableSettings)
        );
    }

    #[test]
    fn merge_adds_providers_and_never_touches_existing_ones() {
        let mut cfg = ProxyConfig::default();
        cfg.providers.insert(
            "relay".into(),
            entry("Relay", "https://relay.example.com/v1", &["kept-key"]),
        );
        cfg.providers.insert(
            "bare".into(),
            entry("Bare", "https://bare.example.com/v1", &[]),
        );
        let claude = |base_url: &str| {
            provider(
                "claude",
                json!({ "env": { "ANTHROPIC_BASE_URL": base_url, "ANTHROPIC_AUTH_TOKEN": "test-key-claude-1" } }),
                json!({}),
            )
        };
        let mut current = codex("Custom", "https://two.example.com/v1");
        current.is_current = true;
        let file = vec![
            codex("Relay", "https://relay.example.com/v1"),
            codex("Custom", "https://one.example.com/v1"),
            current,
            claude("https://bare.example.com"),
            claude("https://one.example.com"),
            provider(
                "gemini",
                json!({ "env": { "GEMINI_API_KEY": "k" } }),
                json!({}),
            ),
        ];
        let report = merge_into(&mut cfg, &file);

        fn ids(list: &[ImportedProvider]) -> Vec<&str> {
            list.iter().map(|i| i.id.as_str()).collect()
        }
        fn reasons(list: &[SkippedProvider]) -> Vec<(&str, &str)> {
            list.iter()
                .map(|s| (s.name.as_str(), s.reason.as_str()))
                .collect()
        }
        assert_eq!(
            ids(&report.imported),
            ["custom", "custom2", "geminiprovider"],
            "a taken name gets a number, the dashboard's way"
        );
        assert_eq!(
            reasons(&report.skipped),
            [
                ("Relay", "already exists as relay"),
                (
                    "claude provider",
                    "same endpoint already imported as custom"
                ),
            ]
        );
        let filled = &report.updated[0];
        assert_eq!(
            (
                filled.id.as_str(),
                filled.name.as_str(),
                filled.detail.as_str()
            ),
            ("bare", "Bare", "added 1 API key(s)")
        );
        assert_eq!(report.updated.len(), 1);
        assert_eq!(
            cfg.providers["relay"].keys,
            ["kept-key"],
            "a provider with keys is left exactly as it was"
        );
        assert_eq!(cfg.providers["bare"].keys, ["test-key-claude-1"]);
        assert_eq!(
            (
                cfg.default_provider.as_str(),
                report.default_provider.as_str()
            ),
            ("custom2", "custom2"),
            "CC Switch's active Codex provider becomes the default when there is none"
        );
        assert_eq!(cfg.providers.len(), 5);
    }

    #[test]
    fn a_shared_endpoint_is_imported_once_and_the_rest_gets_exo_switch_defaults() {
        let mut cfg = ProxyConfig::default();
        let mut shared = codex("Shared", "https://relay.example.com/v1");
        shared.id = "shared-id".into();
        shared.settings["config"] = json!(concat!(
            "model_provider = \"live\"\nmodel = \"gpt-5.6-sol\"\n[model_providers.live]\n",
            "base_url = \"https://relay.example.com/v1\"\nwire_api = \"responses\"\nenv_key = \"RELAY_KEY\"\n",
            "http_headers = { \"X-Title\" = \"Exo\" }\n"
        ));
        shared.endpoints = vec![
            "https://mirror.example.com/v1".into(),
            "https://relay.example.com/v1".into(),
            "https://skip.example.com/plan/v3".into(),
        ];
        let file = vec![
            provider(
                "claude",
                json!({ "env": { "ANTHROPIC_BASE_URL": "https://relay.example.com", "ANTHROPIC_AUTH_TOKEN": "test-key-claude-1" } }),
                json!({}),
            ),
            shared,
        ];
        let report = merge_into(&mut cfg, &file);
        assert_eq!(
            report.imported.len(),
            1,
            "Codex is the more native app for a shared endpoint"
        );
        assert_eq!(
            report.skipped[0].reason,
            "same endpoint already imported as shared"
        );
        let e = &cfg.providers["shared"];
        assert_eq!(e.name, "Shared");
        assert_eq!(e.base_url, "https://relay.example.com/v1");
        assert_eq!(e.keys, ["test-key-codex-1"]);
        assert_eq!(e.env_key, "RELAY_KEY");
        assert_eq!(e.default_model, "gpt-5.6-sol");
        assert_eq!(e.protocol, "responses");
        assert_eq!(
            e.extra_headers,
            BTreeMap::from([("X-Title".to_string(), "Exo".to_string())])
        );
        assert_eq!(
            e.mirror_urls,
            ["https://mirror.example.com/v1"],
            "neither the primary nor an endpoint on another path is a mirror"
        );
        // Nothing CC Switch has no say in differs from a hand-added provider.
        assert_eq!(
            (e.sub.as_str(), e.accent.as_str(), e.fallback_model.as_str()),
            ("relay.example.com - Custom", "#E86A33", "")
        );
    }

    #[test]
    fn gemini_providers_import_for_gemini_cli() {
        let relay = |base_url: &str| {
            provider(
                "gemini",
                json!({ "env": { "GOOGLE_GEMINI_BASE_URL": base_url, "GEMINI_API_KEY": "test-key-gemini-1" } }),
                json!({}),
            )
        };
        // Google's API when none is named, on the path Gemini CLI calls.
        let google = convert(&provider("gemini", json!({ "env": { "GEMINI_API_KEY": "test-key-gemini-2" } }), json!({}))).unwrap();
        assert_eq!(google.base_url, "https://generativelanguage.googleapis.com/v1beta");
        assert_eq!(google.protocol.as_deref(), Some("gemini"));
        assert_eq!(google.url_suffix.as_deref(), Some("/v1beta"));
        assert_eq!(google.keys, ["test-key-gemini-2"]);

        let bare = convert(&relay("https://relay.example.com")).unwrap();
        assert_eq!(bare.base_url, "https://relay.example.com/v1beta");
        assert_eq!(bare.url_suffix.as_deref(), Some("/v1beta"));
        // One already on a versioned path is taken as typed.
        let typed = convert(&relay("https://relay.example.com/v1beta/")).unwrap();
        assert_eq!(typed.base_url, "https://relay.example.com/v1beta");
        assert_eq!(typed.url_suffix.as_deref(), Some(""));

        // A mirror on a bare host gets the same versioned path.
        let mut with_mirror = relay("https://relay.example.com");
        with_mirror.endpoints = vec!["https://backup.example.com".into()];
        assert_eq!(convert(&with_mirror).unwrap().mirror_urls, ["https://backup.example.com/v1beta"]);
    }

    #[test]
    fn base_urls_off_v1_import_exactly_as_written() {
        // Codex calls `<base_url>/responses` itself, so `plan/v3` is the whole path.
        let plan = convert(&codex("Plan", "https://relay.example.com/plan/v3/")).unwrap();
        assert_eq!(plan.base_url, "https://relay.example.com/plan/v3");
        assert_eq!(plan.url_suffix.as_deref(), Some(""));
        // A `/v1` base keeps the default.
        let plain = convert(&codex("Plain", "https://relay.example.com/v1")).unwrap();
        assert_eq!(plain.base_url, "https://relay.example.com/v1");
        assert_eq!(plain.url_suffix, None);

        let mut cfg = ProxyConfig::default();
        let mut p = codex("Plan", "https://relay.example.com/plan/v3");
        p.endpoints = vec![
            "https://mirror.example.com/plan/v3".into(),
            "https://other.example.com/v1".into(),
        ];
        merge_into(&mut cfg, &[p]);
        let e = &cfg.providers["plan"];
        assert_eq!(e.url_suffix, "", "blank, so nothing is ever appended");
        assert_eq!(e.resolved_base_url(), "https://relay.example.com/plan/v3");
        // Alternate endpoints come across exactly as CC Switch listed them.
        assert_eq!(
            e.mirror_urls,
            [
                "https://mirror.example.com/plan/v3",
                "https://other.example.com/v1",
            ]
        );
    }

    #[test]
    fn names_exo_switch_cannot_slug_fall_back_to_the_cc_switch_id() {
        let mut cfg = ProxyConfig::default();
        let mut odd = codex("GLM", "https://relay.example.com/v1");
        odd.name = "智谱".into();
        odd.id = "bigmodel".into();
        merge_into(&mut cfg, &[odd]);
        assert!(cfg.providers.contains_key("bigmodel"));
    }

    #[test]
    fn read_tells_a_sql_backup_a_json_file_and_everything_else_apart() {
        assert_eq!(read(&dump()).unwrap().len(), 3);
        let config =
            "{\"claude\":{\"providers\":{\"a\":{\"name\":\"A\",\"settingsConfig\":{\"env\":{}}}}}}";
        assert_eq!(
            read(&format!("\u{feff}{config}")).unwrap().len(),
            1,
            "a byte-order mark is tolerated"
        );
        assert_eq!(
            read("{\"mcp\":{\"servers\":{}}}").unwrap_err(),
            "No CC Switch providers found in that JSON file."
        );
        assert_eq!(
            read("{not json").unwrap_err(),
            "That file is not valid JSON."
        );
        assert_eq!(
            read("PRAGMA user_version=3;").unwrap_err(),
            "Not a CC Switch file: pick an SQL backup or a config.json export."
        );
        assert_eq!(
            read("CREATE TABLE t (a);").unwrap_err(),
            "Not a CC Switch file: pick an SQL backup or a config.json export."
        );
        assert_eq!(
            read("INSERT INTO mcp_servers (id) VALUES ('m');").unwrap_err(),
            "No CC Switch providers found in that SQL file."
        );
    }

    #[test]
    fn sql_literals_survive_quotes_comments_and_numbers() {
        let sql = "-- INSERT INTO providers VALUES ('fake');\n/* block ; comment */ INSERT OR REPLACE INTO \"t\" VALUES ('it''s `x` \"y\"', -12, 9.0e999, X'0041', CAST(X'7F' AS TEXT), NULL, 1.5);";
        let mut rd = SqlReader::new(sql);
        assert!(rd.next().unwrap().is_word("INSERT"));
        let insert = read_insert(&mut rd).unwrap();
        assert_eq!(insert.table, "t");
        assert_eq!(insert.columns, None);
        assert_eq!(
            insert.rows,
            vec![vec![
                SqlValue::Text("it's `x` \"y\"".into()),
                SqlValue::Integer(-12),
                SqlValue::Real(f64::INFINITY),
                SqlValue::Blob(vec![0, 65]),
                SqlValue::Text("\u{7f}".into()),
                SqlValue::Null,
                SqlValue::Real(1.5),
            ]]
        );
        assert!(rd.next().is_none(), "the statement's `;` is consumed");

        // Rows built from expressions, a trigger body for instance, are not data.
        let mut rd = SqlReader::new("INSERT INTO t VALUES (new.id, 'x');");
        rd.next();
        assert!(read_insert(&mut rd).is_err());
    }
}
