//! Embedded MiSans UI subset loading, system font discovery, and ranked font-picker filtering.

use std::collections::HashSet;

use cosmic_text::{Family, FontSystem};

use crate::config::FontConfig;

const EMBEDDED_UI_FONT_FAMILY: &str = "MiSans";
const MISANS_REGULAR_SUBSET: &[u8] = include_bytes!("../../assets/fonts/MiSans-Regular-subset.ttf");
const MISANS_MEDIUM_SUBSET: &[u8] = include_bytes!("../../assets/fonts/MiSans-Medium-subset.ttf");

#[derive(Clone, Copy)]
pub(super) enum FamilySpec<'a> {
    Ui,
    Mono,
    UiOrName(Option<&'a str>),
    Annotation(Option<&'a str>),
}

pub(super) fn load_embedded_ui_fonts(font_system: &mut FontSystem) {
    font_system
        .db_mut()
        .load_font_data(MISANS_REGULAR_SUBSET.to_vec());
    font_system
        .db_mut()
        .load_font_data(MISANS_MEDIUM_SUBSET.to_vec());
}

pub(super) fn resolve_family_spec<'a>(cfg: &'a FontConfig, spec: FamilySpec<'a>) -> Family<'a> {
    match spec {
        FamilySpec::Ui => Family::Name(cfg.ui_family().unwrap_or(EMBEDDED_UI_FONT_FAMILY)),
        FamilySpec::Mono => match cfg.mono_family() {
            Some(name) => Family::Name(name),
            None => Family::Monospace,
        },
        FamilySpec::UiOrName(name_opt) => {
            if let Some(name) = name_opt.map(str::trim).filter(|s| !s.is_empty()) {
                Family::Name(name)
            } else {
                Family::Name(cfg.ui_family().unwrap_or(EMBEDDED_UI_FONT_FAMILY))
            }
        }
        FamilySpec::Annotation(name_opt) => {
            if let Some(name) = name_opt.map(str::trim).filter(|s| !s.is_empty()) {
                Family::Name(name)
            } else if let Some(name) = cfg.annotation_family() {
                Family::Name(name)
            } else {
                Family::SansSerif
            }
        }
    }
}

pub(super) fn collect_system_families(font_system: &FontSystem) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut families = Vec::new();
    for face in font_system.db().faces() {
        for (raw_name, _) in &face.families {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_owned()) {
                families.push(trimmed.to_owned());
            }
        }
    }
    sort_font_families(&mut families);
    families
}

pub(super) fn sort_font_families(families: &mut [String]) {
    families.sort_by(|a, b| font_sort_key(a).cmp(&font_sort_key(b)));
}

fn font_sort_key(name: &str) -> (u8, String, &str) {
    let group = match name.chars().next() {
        Some(c) if c.is_ascii_alphanumeric() => 0,
        Some(c) if c.is_ascii() => 1,
        _ => 2,
    };
    (group, name.to_ascii_lowercase(), name)
}

pub(super) fn filter_font_family_list(
    families: &[String],
    query: &str,
    recent: &[String],
) -> Vec<String> {
    let trimmed = query.trim();

    // Resolve valid recent entries against known system families (deduplicated, preserving order).
    let mut valid_recent = Vec::new();
    let mut recent_seen = HashSet::new();
    for rec in recent {
        let rec_trimmed = rec.trim();
        if rec_trimmed.is_empty() {
            continue;
        }
        if let Some(canonical) = families
            .iter()
            .find(|f| f.eq_ignore_ascii_case(rec_trimmed))
            && recent_seen.insert(canonical.as_str())
        {
            valid_recent.push(canonical.clone());
        }
    }

    if trimmed.is_empty() {
        let mut out = Vec::with_capacity(families.len());
        out.extend(valid_recent);
        for fam in families {
            if !recent_seen.contains(fam.as_str()) {
                out.push(fam.clone());
            }
        }
        return out;
    }

    let query_lower = trimmed.to_lowercase();
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(|tok| tok.to_lowercase())
        .collect();
    let matches_tokens =
        |fam_lower: &str| tokens.iter().all(|tok| fam_lower.contains(tok.as_str()));

    let mut out = Vec::new();
    let mut emitted = HashSet::new();

    // 1. Matching recent entries first (preserving recency order).
    for rec in &valid_recent {
        if matches_tokens(&rec.to_lowercase()) && emitted.insert(rec.as_str()) {
            out.push(rec.clone());
        }
    }

    // 2. Prefix matches (full query prefix first, then first-token prefix), then substring matches.
    let mut full_prefix = Vec::new();
    let mut token_prefix = Vec::new();
    let mut substring = Vec::new();
    let first_tok = tokens.first().map(String::as_str).unwrap_or("");

    for fam in families {
        if emitted.contains(fam.as_str()) {
            continue;
        }
        let fam_lower = fam.to_lowercase();
        if !matches_tokens(&fam_lower) {
            continue;
        }
        if fam_lower.starts_with(&query_lower) {
            full_prefix.push(fam.clone());
        } else if !first_tok.is_empty() && fam_lower.starts_with(first_tok) {
            token_prefix.push(fam.clone());
        } else {
            substring.push(fam.clone());
        }
    }

    out.extend(full_prefix);
    out.extend(token_prefix);
    out.extend(substring);
    out
}
