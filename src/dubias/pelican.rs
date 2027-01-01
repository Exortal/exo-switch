//! Structural Pelican checks adapted from the local Omnivisium rig. Artwork
//! is never executed, rendered, saved or submitted to a gallery.
use crate::updater::sha256_hex;
use quick_xml::{events::Event, Reader};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
mod document;
#[cfg(test)]
mod profiles;
pub(super) mod references;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Profile {
    #[default]
    Legacy,
    StaticSvg,
    Smil,
    CssSvg,
    StaticHtml,
    AnimatedHtml,
    MultiFrame,
    Mixed,
}
impl Profile {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Legacy => "SVG",
            Self::StaticSvg => "Static SVG",
            Self::Smil => "SMIL SVG",
            Self::CssSvg => "CSS-keyframe SVG",
            Self::StaticHtml => "Static HTML",
            Self::AnimatedHtml => "Animated HTML",
            Self::MultiFrame => "Multi-frame HTML/SVG loop",
            Self::Mixed => "Mixed",
        }
    }
    pub(super) fn html(self) -> bool {
        matches!(
            self,
            Self::StaticHtml | Self::AnimatedHtml | Self::MultiFrame
        )
    }
}

pub(super) struct Challenge {
    marker: String,
    badge: &'static str,
    color: String,
    radius: String,
    motion: bool,
    profile: Profile,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Print {
    marker: String,
    marker_found: bool,
    badge_found: bool,
    wheel_found: bool,
    motion: bool,
    track_ok: bool,
    shapes: usize,
    pub(super) raw: String,
    geometry: String,
    paths: String,
    pub(super) structure: String,
    pub(super) components: Vec<String>,
    pub(super) components_total: usize,
    profile: Profile,
    pub(super) primitives: BTreeMap<String, usize>,
    pub(super) frames: usize,
    pub(super) distinct_frames: usize,
    pub(super) animations: usize,
    pub(super) bound_animations: usize,
    pub(super) limitations: Vec<String>,
}

impl Print {
    pub(super) fn profile(&self) -> Profile {
        self.profile
    }
    pub(super) fn passed(&self) -> bool {
        self.marker_found
            && self.badge_found
            && self.wheel_found
            && self.track_ok
            && !self.geometry.is_empty()
            && self.limitations.is_empty()
    }
    pub(super) fn description(&self) -> String {
        let yes = |v| if v { "yes" } else { "no" };
        let track = self.profile.label();
        format!(
            "{track} · {} shapes · marker {} · badge {} · wheel {} · track {}. {} animation(s), {} bound to artwork; {} frame(s), {} distinct.{}",
            self.shapes,
            yes(self.marker_found),
            yes(self.badge_found),
            yes(self.wheel_found),
            yes(self.track_ok), self.animations, self.bound_animations, self.frames, self.distinct_frames,
            if self.limitations.is_empty() { String::new() } else { format!(" Analysis limits: {}.", self.limitations.join("; ")) }
        )
    }
    pub(super) fn keys(&self) -> impl Iterator<Item = &str> {
        [
            self.raw.as_str(),
            self.geometry.as_str(),
            self.paths.as_str(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
    }
    pub(super) fn reuse(&self, seen: impl Fn(&str) -> bool) -> Option<&'static str> {
        [
            (&self.raw, "Identical SVG"),
            (&self.geometry, "Scene geometry"),
            (&self.paths, "Path geometry"),
        ]
        .into_iter()
        .find_map(|(key, label)| (!key.is_empty() && seen(key)).then_some(label))
    }
    pub(super) fn overlap(&self, other: &Self) -> Option<f64> {
        use std::collections::BTreeSet;
        let a = self.components.iter().collect::<BTreeSet<_>>();
        let b = other.components.iter().collect::<BTreeSet<_>>();
        if a.len().min(b.len()) < 6 {
            return None;
        }
        let common = a.intersection(&b).count();
        (common >= 6).then(|| common as f64 / a.union(&b).count() as f64)
    }
}

fn digest(label: &str, values: &mut [String]) -> String {
    values.sort_unstable();
    sha256_hex(format!("{label}\n{}", values.join("\n")).as_bytes())
}

impl Challenge {
    pub(super) fn new() -> Self {
        let id = uuid::Uuid::new_v4();
        let bytes = id.as_bytes();
        let code = id.simple().to_string();
        Self {
            marker: format!("EXO-{}", &code[18..]),
            color: format!("#{}", &code[..6]),
            radius: (34 + bytes[3] % 25).to_string(),
            badge: if bytes[4] & 1 == 0 { "circle" } else { "rect" },
            motion: bytes[5] & 1 == 0,
            profile: Profile::Legacy,
        }
    }
    pub(super) fn with_profile(profile: Profile) -> Self {
        let mut c = Self::new();
        c.profile = match profile {
            Profile::Legacy => {
                if c.motion {
                    Profile::Smil
                } else {
                    Profile::StaticSvg
                }
            }
            Profile::Mixed => [
                Profile::StaticSvg,
                Profile::Smil,
                Profile::CssSvg,
                Profile::StaticHtml,
                Profile::AnimatedHtml,
                Profile::MultiFrame,
            ][usize::from(uuid::Uuid::new_v4().as_bytes()[0]) % 6],
            p => p,
        };
        c.motion = matches!(
            c.profile,
            Profile::Smil | Profile::CssSvg | Profile::AnimatedHtml | Profile::MultiFrame
        );
        c
    }
    pub(super) fn prompt(&self) -> String {
        let track = match self.profile {
            Profile::CssSvg => "Use one SVG with inline CSS @keyframes that changes a bicycle shape's transform. Bind it to a visible shape using a simple tag, .class or #id selector, a nonzero duration and infinite repetition.",
            Profile::StaticHtml => "Use a complete static HTML document containing one inline SVG. No animation.",
            Profile::AnimatedHtml => "Use complete HTML with one inline SVG. Animate a visible bicycle part with inline CSS @keyframes, using a simple tag, .class or #id selector, nonzero duration and infinite repetition.",
            Profile::MultiFrame => "Use complete HTML with three inline SVGs, each marked data-pelican-frame. Draw a different bicycle pose in each frame. Loop between them using inline CSS @keyframes, nonzero duration, and infinite repetition, with simple #id or .class selectors. Put the single badge, front-wheel and marker only in the first frame.",
            _ if self.motion => "Animate the bicycle using a visible SVG SMIL animate or animateTransform child of a visible shape, with changing values (or from/to), dur and repeatCount.",
            _ => "Use one static SVG without animation.",
        };
        format!("Draw an original pelican riding a bicycle from scratch. {track} No markdown, scripts, links, external assets or tools. Keep CSS self-contained and simple, without escapes, media rules, variables or pseudo-selectors. Use at least six visible SVG shapes. Give the front wheel circle id=\"front-wheel\" and r=\"{}\". On the bike add a visible {} with id=\"probe-badge\" and fill=\"{}\". Draw {} exactly as visible SVG text. Return only the document.",self.radius,self.badge,self.color,self.marker)
    }

    pub(super) fn read(&self, svg: &str) -> Option<Print> {
        let svg = svg.trim();
        if svg.len() > 256 * 1024 {
            return None;
        }
        let prepared = document::prepare(svg, self.profile.html())?;
        let source_hash = sha256_hex(svg.as_bytes());
        let svg = prepared.svg.as_str();
        let mut reader = Reader::from_str(svg);
        reader.config_mut().expand_empty_elements = true;
        let mut result = Print {
            marker: self.marker.clone(),
            motion: self.motion,
            raw: source_hash,
            profile: self.profile,
            structure: prepared.structure,
            primitives: prepared.primitives,
            frames: prepared.frames,
            distinct_frames: prepared.distinct_frames,
            animations: prepared.animations,
            bound_animations: prepared.bound,
            limitations: prepared.limitations,
            ..Default::default()
        };
        let mut stack = Vec::<(bool, bool)>::new(); // hidden, visible text node
        let mut root = false;
        let mut shapes = vec![];
        let mut paths = vec![];
        let mut animated = false;
        let mut motion = false;
        let mut badges = 0;
        let mut wheels = 0;
        loop {
            match reader.read_event().ok()? {
                Event::Start(e) => {
                    if stack.len() >= 64 {
                        return None;
                    }
                    let tag = e.name().into_inner();
                    if stack.is_empty() {
                        if root || tag != "svg" {
                            return None;
                        }
                        root = true;
                    }
                    if matches!(
                        tag,
                        "script" | "style" | "image" | "foreignObject" | "a" | "use" | "iframe"
                    ) || tag.contains(':')
                    {
                        return None;
                    }
                    let mut attrs = BTreeMap::new();
                    for item in e.attributes().take(65) {
                        let a = item.ok()?;
                        let k = a.key.into_inner();
                        if attrs.len() >= 64 || k.starts_with("on") || k.ends_with("href") {
                            return None;
                        }
                        let value = a.value.trim().to_string();
                        if value.contains("url(") && !value.starts_with("url(#") {
                            return None;
                        }
                        attrs.insert(k, value);
                    }
                    let attr = |k: &str| attrs.get(k).map(String::as_str).unwrap_or("");
                    let (ancestor_hidden, in_text) = stack.last().copied().unwrap_or_default();
                    let hidden = ancestor_hidden
                        || matches!(
                            tag,
                            "defs"
                                | "clipPath"
                                | "mask"
                                | "metadata"
                                | "title"
                                | "desc"
                                | "symbol"
                                | "pattern"
                                | "marker"
                        )
                        || attrs.contains_key("hidden")
                        || attr("aria-hidden") == "true"
                        || attr("display") == "none"
                        || matches!(attr("visibility"), "hidden" | "collapse")
                        || attr("opacity").parse::<f64>().is_ok_and(|x| x <= 0.)
                        || attr("font-size") == "0"
                        || !attr("style").is_empty();
                    stack.push((hidden, tag == "text" || (in_text && tag == "tspan")));
                    if hidden {
                        continue;
                    }
                    if matches!(
                        tag,
                        "animate" | "animateTransform" | "animateMotion" | "set"
                    ) {
                        animated = true;
                        motion |= matches!(tag, "animate" | "animateTransform")
                            && !attr("attributeName").is_empty()
                            && !attr("dur").is_empty()
                            && !attr("repeatCount").is_empty();
                    }
                    let positive = |name: &str| {
                        attr(name)
                            .parse::<f64>()
                            .is_ok_and(|n| n.is_finite() && n > 0.0)
                    };
                    if attr("id") == "probe-badge" {
                        badges += 1;
                        result.badge_found = tag == self.badge
                            && attr("fill").eq_ignore_ascii_case(&self.color)
                            && if tag == "circle" {
                                positive("r")
                            } else {
                                positive("width") && positive("height")
                            };
                        continue;
                    }
                    if attr("id") == "front-wheel" {
                        wheels += 1;
                        result.wheel_found = tag == "circle" && attr("r") == self.radius;
                        continue;
                    }
                    if !matches!(
                        tag,
                        "path" | "circle" | "ellipse" | "rect" | "line" | "polygon" | "polyline"
                    ) {
                        continue;
                    }
                    let mut parts = vec![tag.to_owned()];
                    for k in [
                        "d",
                        "points",
                        "x",
                        "y",
                        "cx",
                        "cy",
                        "r",
                        "rx",
                        "ry",
                        "x1",
                        "y1",
                        "x2",
                        "y2",
                        "width",
                        "height",
                        "transform",
                    ] {
                        let v = attr(k);
                        if !v.is_empty() {
                            parts.push(format!(
                                "{k}={}",
                                v.split(|c: char| c.is_whitespace() || c == ',')
                                    .filter(|s| !s.is_empty())
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            ));
                        }
                    }
                    if parts.len() < 2 {
                        continue;
                    }
                    if tag == "path" && !attr("d").is_empty() {
                        // Retain numeric boundaries: "1 23" and "12 3" differ.
                        paths.push(parts[1].clone());
                    }
                    shapes.push(parts.join("|"));
                }
                Event::End(_) => {
                    stack.pop()?;
                }
                Event::Text(text) => {
                    let s = text.as_ref().trim();
                    if stack.is_empty() && !s.is_empty() {
                        return None;
                    }
                    if stack.last() == Some(&(false, true)) && s == self.marker {
                        result.marker_found = true;
                    }
                }
                Event::Decl(_) if !root => (),
                Event::Comment(_) => (),
                Event::Eof if root && stack.is_empty() => break,
                _ => return None,
            }
        }
        result.track_ok = match self.profile {
            Profile::CssSvg | Profile::AnimatedHtml => prepared.bound > 0,
            Profile::MultiFrame => prepared.animated_frames >= 3 && prepared.distinct_frames >= 3,
            _ if self.motion => motion && prepared.bound > 0,
            _ => !animated && prepared.animations == 0,
        };
        result.badge_found &= badges == 1;
        result.wheel_found &= wheels == 1;
        result.shapes = shapes.len();
        if shapes.len() >= 4 {
            result.components = shapes.iter().map(|s| sha256_hex(s.as_bytes())).collect();
            result.components.sort_unstable();
            result.components.dedup();
            result.components_total = result.components.len();
            // Keep a deterministic sketch, not thousands of hashes per history entry.
            result.components.truncate(128);
            result.geometry = digest("scene", &mut shapes);
        }
        if paths.len() >= 2 && paths.iter().map(String::len).sum::<usize>() >= 60 {
            result.paths = digest("paths", &mut paths);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(c: &Challenge) -> String {
        let motion = if c.motion {
            r#"<animate attributeName="cy" dur="2s" repeatCount="indefinite" values="2;3;2"/>"#
        } else {
            ""
        };
        format!(
            r#"<svg><text>{}</text><{} id="probe-badge" width="6" height="6" r="3" fill="{}"/>
            <circle id="front-wheel" r="{}"/><circle cy="2" r="10">{motion}</circle><rect width="20" height="4"/>
            <path d="M 10 30 C 40 58 21 32 23 42 L 155 201 Z"/><path d="M 24 40 C 60 17 44 59 57 16 L 218 234 Z"/></svg>"#,
            c.marker, c.badge, c.color, c.radius
        )
    }

    #[test]
    fn fresh_marks_and_animated_wrappers_do_not_hide_reuse() {
        let mut c = Challenge::new();
        c.motion = false;
        let original = scene(&c);
        let first = c.read(&original).unwrap();
        assert!(first.passed());
        let mut next = Challenge::new();
        next.motion = true;
        let different =
            scene(&next).replace("cy=\"2\" r=\"10\"", "r=\"10\" cy=\"2\" fill=\"blue\"");
        let second = next.read(&different).unwrap();
        assert!(second.passed());
        assert_ne!(first.raw, second.raw);
        assert_eq!(first.geometry, second.geometry);
        assert_eq!(
            second.reuse(|key| first.keys().any(|k| k == key)),
            Some("Scene geometry")
        );
        let third = next
            .read(&different.replace("r=\"10\"", "r=\"11\""))
            .unwrap();
        assert_eq!(
            third.reuse(|key| first.keys().any(|k| k == key)),
            Some("Path geometry")
        );
        assert!(!next.read(&original).unwrap().passed());
    }

    #[test]
    fn refuse_hidden_labels_invalid_documents_and_active_content() {
        let c = Challenge::new();
        let original = scene(&c);
        for hide in [
            "<g opacity='0'><text>",
            "<g display='none'><text>",
            "<defs><text>",
        ] {
            let end = if hide.starts_with("<defs>") {
                "</text></defs>"
            } else {
                "</text></g>"
            };
            assert!(
                !c.read(&original.replace("<text>", hide).replace("</text>", end))
                    .unwrap()
                    .marker_found
            );
        }
        for hidden in [
            "<!--stamp-->",
            "<title>stamp</title>",
            "<metadata>stamp</metadata>",
        ] {
            let replacement = hidden.replace("stamp", &c.marker);
            let markup = original.replace(&format!("<text>{}</text>", c.marker), &replacement);
            assert!(!c.read(&markup).unwrap().passed());
        }
        for bad in [
            "<svg>",
            "<svg/><svg/>",
            "<svg><script/></svg>",
            "<svg onload='x'/>",
            "<!DOCTYPE svg><svg/>",
            "<html><svg/></html>",
        ] {
            assert!(c.read(bad).is_none(), "{bad}");
        }
    }
}
