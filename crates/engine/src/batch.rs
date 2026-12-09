use std::collections::HashSet;

const MAX_EXPANDED_URLS: usize = 500;

/// Expand a multi-line text block containing URLs, magnet links, and bracketed range patterns
/// such as `https://cdn.example.com/img_[001-010].jpg` or `file_[a-e].bin`.
pub fn expand_batch_input(input: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut results = Vec::new();

    for token in input.split_whitespace() {
        let clean = token.trim_matches(|c: char| matches!(c, ',' | ';' | '"' | '\'' | '<' | '>' | '(' | ')'));
        if !(clean.starts_with("http://")
            || clean.starts_with("https://")
            || clean.starts_with("magnet:?"))
        {
            continue;
        }

        for expanded in expand_single_pattern(clean) {
            if seen.insert(expanded.clone()) {
                results.push(expanded);
                if results.len() >= MAX_EXPANDED_URLS {
                    return results;
                }
            }
        }
    }

    results
}

fn expand_single_pattern(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('[') else {
        return vec![pattern.to_string()];
    };
    let Some(rel_close) = pattern[open + 1..].find(']') else {
        return vec![pattern.to_string()];
    };
    let close = open + 1 + rel_close;
    let spec = &pattern[open + 1..close];
    let prefix = &pattern[..open];
    let suffix = &pattern[close + 1..];

    let Some((range_part, step)) = parse_step(spec) else {
        return vec![pattern.to_string()];
    };

    let Some((start_str, end_str)) = range_part.split_once('-') else {
        return vec![pattern.to_string()];
    };

    let mut out = Vec::new();

    // Numeric range (with zero-padding support, e.g. 001-025)
    if let (Ok(start), Ok(end)) = (start_str.parse::<u64>(), end_str.parse::<u64>()) {
        if start <= end {
            let width = if start_str.starts_with('0') && start_str.len() > 1 {
                start_str.len()
            } else {
                0
            };
            let mut cur = start;
            while cur <= end && out.len() < MAX_EXPANDED_URLS {
                let formatted = if width > 0 {
                    format!("{cur:0width$}")
                } else {
                    cur.to_string()
                };
                out.push(format!("{prefix}{formatted}{suffix}"));
                cur = cur.saturating_add(step);
            }
            return out;
        }
    }

    // Single-letter alphabetic range (e.g. a-f)
    if start_str.len() == 1 && end_str.len() == 1 {
        let s = start_str.as_bytes()[0];
        let e = end_str.as_bytes()[0];
        if s.is_ascii_alphabetic() && e.is_ascii_alphabetic() && s <= e {
            let mut cur = s;
            while cur <= e && out.len() < MAX_EXPANDED_URLS {
                out.push(format!("{prefix}{}{suffix}", cur as char));
                cur = cur.saturating_add(step as u8);
            }
            return out;
        }
    }

    vec![pattern.to_string()]
}

fn parse_step(spec: &str) -> Option<(&str, u64)> {
    if let Some((range, step_s)) = spec.split_once(':') {
        let step = step_s.parse::<u64>().ok()?;
        if step == 0 {
            return None;
        }
        Some((range, step))
    } else {
        Some((spec, 1))
    }
}
