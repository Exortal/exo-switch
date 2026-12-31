use super::*;

fn artwork(c: &Challenge, offset: usize, marks: bool) -> String {
    let marks = if marks {
        format!(
            r#"<text>{}</text><{} id="probe-badge" width="6" height="6" r="3" fill="{}"/><circle id="front-wheel" r="{}"/>"#,
            c.marker, c.badge, c.color, c.radius
        )
    } else {
        String::new()
    };
    let shapes = (0..8)
        .map(|i| {
            format!(
                r#"<circle cx="{}" cy="{}" r="{}"/>"#,
                offset + 10 * i,
                i * 3,
                2 + i
            )
        })
        .collect::<String>();
    format!("{marks}<g id=\"bike\">{shapes}</g>")
}

fn scene(c: &Challenge) -> String {
    let style = "<style>@keyframes ride{from{transform:translateX(0px)}to{transform:translateX(10px)}}#bike{animation:ride 2s infinite}</style>";
    let mut svg = format!("<svg>{}</svg>", artwork(c, 0, true));
    match c.profile {
        Profile::StaticSvg => svg,
        Profile::Smil => svg.replace("<g id=\"bike\">", "<g id=\"bike\"><animateTransform attributeName=\"transform\" type=\"translate\" dur=\"2s\" repeatCount=\"indefinite\" values=\"0;10;0\"/>"),
        Profile::CssSvg => svg.replace("<svg>", &format!("<svg>{style}")),
        Profile::StaticHtml => format!("<!doctype html><html><body>{svg}</body></html>"),
        Profile::AnimatedHtml => format!("<html><head>{style}</head><body>{svg}</body></html>"),
        Profile::MultiFrame => {
            svg = (0..3).map(|i| format!("<svg data-pelican-frame=\"{i}\" class=\"frame\">{}</svg>", artwork(c, i, i == 0))).collect();
            format!("<html><head><style>@keyframes loop{{from{{opacity:1}}to{{opacity:0.1}}}}.frame{{animation:loop 3s infinite}}</style></head><body>{svg}</body></html>")
        }
        _ => unreachable!(),
    }
}

#[test]
fn all_six_concrete_profiles_have_checked_geometry_and_motion() {
    for profile in [
        Profile::StaticSvg,
        Profile::Smil,
        Profile::CssSvg,
        Profile::StaticHtml,
        Profile::AnimatedHtml,
        Profile::MultiFrame,
    ] {
        let c = Challenge::with_profile(profile);
        let art = c
            .read(&scene(&c))
            .unwrap_or_else(|| panic!("{profile:?} rejected"));
        assert!(art.passed(), "{profile:?}: {}", art.description());
        assert!(!art.structure.is_empty());
        assert!(art.components.len() >= 6);
        if profile == Profile::MultiFrame {
            assert_eq!((art.frames, art.distinct_frames), (3, 3));
        }
    }
}

#[test]
fn unused_zero_duration_hidden_or_unbound_animation_never_passes() {
    let c = Challenge::with_profile(Profile::CssSvg);
    let valid = scene(&c);
    for bad in [
        valid.replace("#bike{animation", "#unused{animation"),
        valid.replace("2s infinite", "0s infinite"),
        valid.replace("2s infinite", "2s infinite;animation-play-state:paused"),
        valid.replace("translateX(10px)", "translateX(0px)"),
        valid.replace("#bike{animation", "#bike{display:none;animation"),
    ] {
        assert!(!c.read(&bad).unwrap().passed(), "{bad}");
    }
    let c = Challenge::with_profile(Profile::MultiFrame);
    let repeated = scene(&c)
        .replace(&artwork(&c, 1, false), &artwork(&c, 0, false))
        .replace(&artwork(&c, 2, false), &artwork(&c, 0, false));
    assert!(!c.read(&repeated).unwrap().passed());
    let no_frames_animated = scene(&c).replace(".frame{animation", "#bike{animation");
    assert!(!c.read(&no_frames_animated).unwrap().passed());
}

#[test]
fn html_visibility_limits_and_safe_data_only_contract() {
    let c = Challenge::with_profile(Profile::StaticHtml);
    let valid = scene(&c);
    let hidden = valid
        .replace("<text>", "<g style=\"opacity:0.0\"><text>")
        .replace("</text>", "</text></g>");
    assert!(!c.read(&hidden).unwrap().passed());
    for bad in [
        valid.replace("<body>", "<body><script>alert(1)</script>"),
        valid.replace("<body>", "<body><img src='https://invalid.test/x'>"),
        valid.replace(
            "<body>",
            "<body><style>@import 'https://invalid.test';</style>",
        ),
        valid.replace("<body>", "<body onload='x'>"),
        valid.replace(
            "<body>",
            "<body><style>text{fill:url(https://invalid.test)}</style>",
        ),
        "<html><body>".to_string()
            + &"<g>".repeat(70)
            + "<svg/>"
            + &"</g>".repeat(70)
            + "</body></html>",
    ] {
        assert!(c.read(&bad).is_none());
    }
    let limited = valid.replace("<body>", "<body><style>svg text{fill:red}</style>");
    assert!(!c.read(&limited).unwrap().passed());
}

#[test]
fn partial_geometry_is_review_evidence_not_an_identity_vote() {
    let c = Challenge::with_profile(Profile::StaticSvg);
    let first = c.read(&scene(&c)).unwrap();
    let second = c.read(&scene(&c).replace("r=\"9\"", "r=\"20\"")).unwrap();
    let overlap = first.overlap(&second).unwrap();
    assert!((0.7..0.9).contains(&overlap));
    assert_ne!(first.geometry, second.geometry);
    assert_eq!(first.overlap(&first), Some(1.));
}

#[test]
fn dense_artwork_keeps_a_bounded_deterministic_component_sketch() {
    let c = Challenge::with_profile(Profile::StaticSvg);
    let shapes = (0..512)
        .map(|i| format!("<circle cx=\"{i}\" r=\"2\"/>"))
        .collect::<Vec<_>>();
    let first = c.read(&format!("<svg>{}</svg>", shapes.join(""))).unwrap();
    let reversed = c
        .read(&format!(
            "<svg>{}</svg>",
            shapes.iter().rev().cloned().collect::<String>()
        ))
        .unwrap();
    assert_eq!(first.components_total, 512);
    assert_eq!(first.components.len(), 128);
    assert_eq!(first.components, reversed.components);
    assert_eq!(first.geometry, reversed.geometry);
    assert_ne!(first.raw, reversed.raw);
}

#[test]
fn malformed_css_selectors_cannot_panic_the_artwork_analyzer() {
    let c = Challenge::with_profile(Profile::CssSvg);
    for selector in ["##bike", "..bike", "#123", ".123", "#.#bike"] {
        let invalid = scene(&c).replace("#bike{animation", &format!("{selector}{{animation"));
        let art = c.read(&invalid).unwrap();
        assert!(!art.passed());
        assert!(!art.limitations.is_empty());
    }
}

#[test]
fn hidden_geometry_and_challenge_marks_cannot_supply_frame_diversity() {
    let c = Challenge::with_profile(Profile::MultiFrame);
    let repeated = (0..3)
        .map(|i| {
            format!("<svg data-pelican-frame=\"{i}\" class=\"frame\">{}<circle hidden=\"hidden\" cx=\"{i}\" r=\"2\"/></svg>", artwork(&c, 0, i == 0))
        })
        .collect::<String>();
    let invalid = format!("<html><head><style>@keyframes loop{{from{{opacity:1}}to{{opacity:0.1}}}}.frame{{animation:loop 3s infinite}}</style></head><body>{repeated}</body></html>");
    let art = c.read(&invalid).unwrap();
    assert!(!art.passed());
    assert_eq!(art.distinct_frames, 1);
}
