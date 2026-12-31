//! Inert, bounded structural analysis. CSS support is deliberately finite;
//! unsupported layout is reported, never interpreted as a rendered result.
use super::*;
use dom_query::{Document, Selection};
use std::collections::BTreeSet;

pub(super) struct Prepared {
    pub svg: String,
    pub structure: String,
    pub primitives: BTreeMap<String, usize>,
    pub frames: usize,
    pub distinct_frames: usize,
    pub animations: usize,
    pub bound: usize,
    pub animated_frames: usize,
    pub limitations: Vec<String>,
}

fn declarations(css: &str) -> impl Iterator<Item = (&str, &str)> {
    css.split(';')
        .filter_map(|part| part.split_once(':'))
        .map(|(k, v)| (k.trim(), v.trim()))
}

fn blocks(css: &str) -> Option<Vec<(&str, &str)>> {
    let mut rest = css.trim();
    let mut out = vec![];
    while !rest.is_empty() {
        let at = rest.find('{')?;
        let mut depth = 1usize;
        let mut end = None;
        for (i, byte) in rest.bytes().enumerate().skip(at + 1) {
            match byte {
                b'{' => depth += 1,
                b'}' => depth = depth.checked_sub(1)?,
                _ => (),
            }
            if depth > 4 {
                return None;
            }
            if depth == 0 {
                end = Some(i);
                break;
            }
        }
        let end = end?;
        out.push((rest[..at].trim(), &rest[at + 1..end]));
        if out.len() > 256 {
            return None;
        }
        rest = rest[end + 1..].trim();
    }
    Some(out)
}

fn simple(selector: &str) -> bool {
    let token = selector
        .strip_prefix('#')
        .or_else(|| selector.strip_prefix('.'))
        .unwrap_or(selector);
    !token.is_empty()
        && token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && dom_query::Matcher::new(selector).is_ok()
}

fn duration(value: &str) -> bool {
    value.split_whitespace().any(|s| {
        s.strip_suffix("ms")
            .or_else(|| s.strip_suffix('s'))
            .and_then(|s| s.parse::<f64>().ok())
            .is_some_and(|n| n.is_finite() && n > 0.)
    })
}

fn hidden(node: &Selection<'_>) -> bool {
    let mut node = node.clone();
    for _ in 0..65 {
        if node.is_empty() {
            return false;
        }
        if node.is("[hidden],[aria-hidden=true],defs,metadata,title,desc,head")
            || node.attr_or("display", "").eq_ignore_ascii_case("none")
            || matches!(
                node.attr_or("visibility", "").as_ref(),
                "hidden" | "collapse"
            )
            || node
                .attr_or("opacity", "1")
                .parse::<f64>()
                .is_ok_and(|n| n <= 0.)
            || node
                .attr_or("font-size", "1")
                .trim_end_matches(['p', 'x', 'e', 'm', '%'])
                .parse::<f64>()
                .is_ok_and(|n| n <= 0.)
        {
            return true;
        }
        node = node.parent();
    }
    true
}

pub(super) fn prepare(markup: &str, html: bool) -> Option<Prepared> {
    if markup.len() > 256 * 1024 {
        return None;
    }
    let lower = markup.to_ascii_lowercase();
    if lower.contains("<!entity")
        || lower.contains("<!doctype") && (!html || !lower.contains("<!doctype html>"))
    {
        return None;
    }
    // Validate SVG XML before the HTML parser can repair a malformed document.
    if !html {
        let mut reader = Reader::from_str(markup);
        reader.config_mut().expand_empty_elements = true;
        let mut depth = 0usize;
        let mut roots = 0;
        loop {
            match reader.read_event().ok()? {
                Event::Start(e) => {
                    if depth == 0 {
                        if e.name().as_ref() != "svg" {
                            return None;
                        }
                        roots += 1;
                    }
                    depth += 1;
                    if depth > 64 {
                        return None;
                    }
                }
                Event::End(_) => depth = depth.checked_sub(1)?,
                Event::Text(t) if depth == 0 && !t.as_ref().trim().is_empty() => return None,
                Event::Eof => {
                    if depth != 0 || roots != 1 {
                        return None;
                    }
                    break;
                }
                Event::DocType(_) => return None,
                _ => (),
            }
        }
    } else if !lower.trim_start().starts_with("<html")
        && !lower.trim_start().starts_with("<!doctype html>")
    {
        return None;
    }
    let doc = Document::from(markup);
    let all = doc.select("*");
    if all.length() > 4096 || doc.select("svg").is_empty() {
        return None;
    }
    if !doc.select("script,iframe,frame,object,embed,image,img,foreignObject,a,use,link,base,form,input,video,audio,canvas,template").is_empty() { return None; }
    for node in all.iter() {
        if node.nodes()[0].ancestors_it(None).take(66).count() > 64 {
            return None;
        }
        let attrs = node.attrs();
        if attrs.len() > 64 {
            return None;
        }
        for a in attrs {
            let name = a.name.local.to_string().to_ascii_lowercase();
            let value = a.value.to_ascii_lowercase();
            if name.starts_with("on")
                || matches!(
                    name.as_str(),
                    "href" | "src" | "srcdoc" | "action" | "http-equiv"
                )
                || a.name.prefix.is_some()
                || value.contains("url(") && !value.starts_with("url(#")
            {
                return None;
            }
        }
    }
    let mut css = doc.select("style").text().to_string();
    // Reject alternate encodings and external CSS. The submitted document is never run.
    let css_lower = css.to_ascii_lowercase();
    if css_lower.contains([char::from(92), '<', '>'])
        || ["url(", "@import", "expression(", "/*", "var("]
            .iter()
            .any(|s| css_lower.contains(s))
    {
        return None;
    }
    let parsed = blocks(&css)?;
    let mut keyframes = BTreeSet::new();
    let mut limitations = BTreeSet::new();
    let mut rules = vec![];
    for (selector, body) in &parsed {
        if let Some(name) = selector.strip_prefix("@keyframes ") {
            let frames = blocks(body)?;
            let distinct = frames
                .iter()
                .map(|(_, b)| b.split_whitespace().collect::<String>())
                .collect::<BTreeSet<_>>();
            if simple(name.trim()) && frames.len() >= 2 && distinct.len() >= 2 {
                keyframes.insert(name.trim().to_string());
            }
        } else if selector.starts_with('@') {
            limitations.insert("Unsupported CSS at-rule".to_string());
        } else {
            for sel in selector.split(',').map(str::trim) {
                if simple(sel) {
                    rules.push((sel, *body));
                } else {
                    limitations.insert("Unsupported CSS selector".to_string());
                }
            }
        }
    }
    // Apply the supported visibility/presentation subset before collecting geometry.
    // Native SVG presentation attributes remain visible to the existing XML checks.
    for (selector, body) in &rules {
        for (name, value) in declarations(body) {
            if matches!(
                name,
                "display" | "visibility" | "opacity" | "font-size" | "fill" | "stroke"
            ) {
                doc.select(selector).set_attr(name, value);
            }
        }
    }
    for node in doc.select("[style]").iter() {
        let inline = node.attr_or("style", "").to_string();
        let compact = inline.to_ascii_lowercase();
        if compact.contains([char::from(92), '<', '>'])
            || ["url(", "expression(", "var("]
                .iter()
                .any(|s| compact.contains(s))
        {
            return None;
        }
        for (name, value) in declarations(&inline) {
            if matches!(
                name,
                "display" | "visibility" | "opacity" | "font-size" | "fill" | "stroke"
            ) {
                node.set_attr(name, value);
            }
        }
    }
    let mut animations = doc
        .select("animate,animateTransform,animateMotion,set")
        .length();
    let mut bound = 0;
    for node in doc.select("animate,animateTransform,animateMotion").iter() {
        if hidden(&node) {
            continue;
        }
        let parent = node.parent();
        let tag = parent
            .nodes()
            .first()
            .and_then(|n| n.node_name())
            .unwrap_or_default();
        let values = node.attr_or("values", "").to_string();
        let values = values
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<BTreeSet<_>>();
        let changed = values.len() >= 2
            || node
                .attr("from")
                .zip(node.attr("to"))
                .is_some_and(|(a, b)| a != b);
        if matches!(
            tag.as_ref(),
            "g" | "path" | "circle" | "rect" | "ellipse" | "polygon" | "polyline" | "line"
        ) && duration(&node.attr_or("dur", ""))
            && !node.attr_or("repeatCount", "").is_empty()
            && changed
        {
            bound += 1;
        }
    }
    // Count distinct target elements, not unused declarations or unrelated keyframes.
    let mut css_targets = BTreeSet::new();
    let mut animated_frames = 0;
    for (index, node) in all.iter().enumerate() {
        let mut styles = rules
            .iter()
            .filter(|(sel, _)| node.is(sel))
            .map(|(_, b)| b.to_string())
            .collect::<Vec<_>>();
        if let Some(inline) = node.attr("style") {
            styles.push(inline.to_string());
        }
        let mut props = BTreeMap::new();
        for style in &styles {
            for (k, v) in declarations(style) {
                props.insert(k, v);
            }
        }
        let shorthand = props.get("animation").copied().unwrap_or("");
        let name = props.get("animation-name").copied().unwrap_or_else(|| {
            shorthand
                .split_whitespace()
                .find(|s| keyframes.contains(*s))
                .unwrap_or("")
        });
        if !shorthand.is_empty() || !name.is_empty() {
            animations += 1;
        }
        let time = props
            .get("animation-duration")
            .copied()
            .unwrap_or(shorthand);
        let repeat = props
            .get("animation-iteration-count")
            .copied()
            .unwrap_or(shorthand);
        let has_scene = !node
            .select("svg,path,circle,rect,ellipse,polygon,line,polyline")
            .is_empty()
            || node.is("svg,path,circle,rect,ellipse,polygon,line,polyline");
        if !hidden(&node)
            && has_scene
            && keyframes.contains(name)
            && duration(time)
            && repeat.split_whitespace().any(|s| s == "infinite")
            && props.get("animation-play-state") != Some(&"paused")
        {
            css_targets.insert(index);
            if node.is("[data-pelican-frame]") {
                animated_frames += 1;
            }
        }
    }
    bound += css_targets.len();
    // A static analysis cannot prove opacity-keyframe visibility. Keep animated
    // frame groups for geometry, but never credit hidden challenge labels.
    let frame_roots = doc.select("[data-pelican-frame]");
    let frames = if frame_roots.is_empty() {
        1
    } else {
        frame_roots.length()
    };
    if frames > 12 {
        return None;
    }
    let mut frame_hashes = BTreeSet::new();
    for frame in frame_roots.iter() {
        if !frame.select("[data-pelican-frame]").is_empty() {
            return None;
        }
        let mut geometry = frame
            .select("path,circle,ellipse,rect,line,polygon,polyline")
            .iter()
            .filter(|node| !hidden(node))
            .filter(|node| {
                !matches!(
                    node.attr_or("id", "").as_ref(),
                    "probe-badge" | "front-wheel"
                )
            })
            .map(|n| {
                let mut attrs = n
                    .attrs()
                    .into_iter()
                    .filter(|a| {
                        matches!(
                            a.name.local.as_ref(),
                            "d" | "points"
                                | "x"
                                | "y"
                                | "cx"
                                | "cy"
                                | "r"
                                | "rx"
                                | "ry"
                                | "x1"
                                | "y1"
                                | "x2"
                                | "y2"
                                | "width"
                                | "height"
                                | "transform"
                        )
                    })
                    .map(|a| format!("{}={}", a.name.local, a.value))
                    .collect::<Vec<_>>();
                attrs.sort();
                format!(
                    "{}:{}",
                    n.nodes()[0].node_name().unwrap_or_default(),
                    attrs.join("|")
                )
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if geometry.len() >= 4 {
            frame_hashes.insert(digest("frame", &mut geometry));
        }
    }
    let distinct_frames = if frames == 1 { 1 } else { frame_hashes.len() };
    doc.select("style").remove();
    doc.select("[style]").remove_attr("style");
    // HTML ancestor visibility must survive extraction of its SVG descendants.
    for node in all.iter() {
        if hidden(&node) {
            node.remove();
        }
    }
    let roots = doc.select("svg");
    let mut primitives = BTreeMap::new();
    let mut structure = vec![];
    for node in doc.select("svg *").iter() {
        let tag = node.nodes()[0].node_name()?.to_string();
        if matches!(
            tag.as_str(),
            "path" | "circle" | "ellipse" | "rect" | "line" | "polygon" | "polyline"
        ) {
            *primitives.entry(tag.clone()).or_default() += 1;
        }
        structure.push(format!(
            "{}:{tag}",
            node.nodes()[0].ancestors_it(None).take(65).count()
        ));
    }
    css.clear();
    let svg = if html {
        format!(
            "<svg>{}</svg>",
            roots
                .iter()
                .filter(|n| n.nodes()[0]
                    .ancestors_it(None)
                    .all(|a| a.node_name().is_none_or(|name| name.as_ref() != "svg")))
                .map(|n| n.html().to_string())
                .collect::<String>()
        )
    } else {
        roots.first().html().to_string()
    };
    Some(Prepared {
        svg,
        structure: digest("structure", &mut structure),
        primitives,
        frames,
        distinct_frames,
        animations,
        bound,
        animated_frames,
        limitations: limitations.into_iter().collect(),
    })
}
