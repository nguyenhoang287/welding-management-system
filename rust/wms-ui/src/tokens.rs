//! The embedded stylesheets.
//!
//! <para>The CSS is compiled INTO the binary, not read from disk at run time:
//! the desktop clients ship as one executable on machines where nobody will
//! remember to keep two files beside it. Hosts that inject a single `<style>`
//! tag use [`all_css`]; hosts with a `with_custom_head` window config can
//! format the two constants themselves.</para>

/// Design tokens: colours, the spacing scale, control heights, shell widths.
///
/// The single source for every Rust client: the manager injects it via
/// [`all_css`], and the desktop client injects it beside its own component
/// sheet (`wms-desktop/src/main.rs`). The copy the desktop used to carry was
/// retired when this crate became the source; its values were verified
/// identical first and are pinned by the desktop's `style_contract` tests.
pub const TOKENS_CSS: &str = include_str!("../assets/tokens.css");

/// The shared component classes: shell, buttons, inputs, pills, cards,
/// tables, dialogs, toasts, banners, empty/refusal panels, skeleton.
pub const APP_CSS: &str = include_str!("../assets/app.css");

/// Both sheets joined in dependency order (tokens first, so classes can
/// reference the variables they define).
pub fn all_css() -> String {
    format!("{TOKENS_CSS}\n{APP_CSS}")
}

/// Strip `/* ... */` comments so the contract tests below parse declarations
/// and selectors, not prose. The stylesheet text never contains the sequence
/// `/*` inside a value, so a plain scanner is enough. Test-only: the shipped
/// library injects the sheets verbatim.
#[cfg(test)]
pub(crate) fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(open) = rest.find("/*") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        match after.find("*/") {
            Some(close) => rest = &after[close + 2..],
            // An unterminated comment is a broken sheet; keep what came before
            // it and let the tests that parse the result fail loudly.
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// The `--name: value` pairs of a stylesheet's `:root` block, in file order.
/// Duplicate names keep every occurrence; callers that need a map dedupe.
#[cfg(test)]
pub(crate) fn parse_tokens(css: &str) -> Vec<(String, String)> {
    // The stripped sheet is a local, not a temporary: `body` borrows from it
    // for the whole scan.
    let stripped = strip_comments(css);
    let body = match stripped.split_once(":root") {
        Some((_, rest)) => rest,
        None => return Vec::new(),
    };
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(dash) = rest.find("--") {
        let after = &rest[dash + 2..];
        let Some(colon) = after.find(':') else { break };
        let Some(semi) = after[colon + 1..].find(';') else {
            break;
        };
        let name = format!("--{}", after[..colon].trim());
        let value = after[colon + 1..colon + 1 + semi].trim().to_string();
        out.push((name, value));
        rest = &after[colon + 1 + semi + 1..];
    }
    out
}

/// Every `var(--name)` a stylesheet references, without duplicates.
#[cfg(test)]
pub(crate) fn referenced_vars(css: &str) -> Vec<String> {
    let mut out = Vec::new();
    let body = strip_comments(css);
    let mut rest = body.as_str();
    while let Some(open) = rest.find("var(--") {
        let after = &rest[open + 4..]; // skip "var("
        let raw: String = after[2..]
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
            .collect();
        let name = format!("--{raw}");
        if !out.contains(&name) {
            out.push(name);
        }
        // Advance past what was consumed: "--" plus the name itself.
        rest = &after[2 + raw.len()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{APP_CSS, TOKENS_CSS, all_css, parse_tokens, referenced_vars};
    use std::collections::BTreeSet;

    /// `all_css` is tokens FIRST: the classes reference the variables the
    /// tokens define, and a sheet resolved the other way would render unstyled.
    #[test]
    fn all_css_joins_tokens_before_the_component_classes() {
        let css = all_css();
        assert!(css.starts_with(TOKENS_CSS), "tokens must come first");
        assert!(
            css[TOKENS_CSS.len()..].trim_start().starts_with(APP_CSS),
            "app.css must follow the tokens"
        );
    }

    /// The crate's own contract, mirrored by wms-desktop's `style_contract`
    /// tests for its sheet: no class may reference a variable the tokens do
    /// not define, or that rule silently computes to nothing.
    #[test]
    fn every_variable_the_classes_use_is_defined_by_the_tokens() {
        let defined: BTreeSet<String> = parse_tokens(TOKENS_CSS)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        let used = referenced_vars(APP_CSS);
        assert!(!used.is_empty(), "the scanner must find references at all");
        let missing: Vec<&String> = used
            .iter()
            .filter(|name| !defined.contains(*name))
            .collect();
        assert!(
            missing.is_empty(),
            "app.css references variables the tokens do not define: {missing:?}"
        );
    }

    /// The scanner must actually see multi-declaration lines (`--ok: …;
    /// --ok-soft: …;` share one line in the file), or the coverage check above
    /// would pass against a half-empty map.
    #[test]
    fn parse_tokens_reads_every_declaration_on_a_line() {
        let tokens = parse_tokens(TOKENS_CSS);
        let names: Vec<&str> = tokens.iter().map(|(k, _)| k.as_str()).collect();
        for expected in ["--ok", "--ok-soft", "--ok-ink", "--r-full", "--z-toast"] {
            assert!(names.contains(&expected), "missing {expected} in {names:?}");
        }
        let ok = tokens.iter().find(|(k, _)| k == "--ok").unwrap();
        assert_eq!(ok.1, "#148A57");
    }
}
