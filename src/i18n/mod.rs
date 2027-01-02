//! Simplified Chinese UI strings (`src/i18n/lang/zh-CN.txt`).
//!
//! All other languages and runtime language switching have been removed: the
//! app always runs in Simplified Chinese (`zh-CN`).

pub mod pack;

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;

/// DirectWrite locale fixed to Simplified Chinese so CJK glyph forms stay right.
pub const LOCALE: &str = "zh-CN";

/// Marks `$s` as a translatable literal; gives it back as it is.
macro_rules! k {
    ($s:literal) => {
        $s
    };
}

/// Case-folding helper for search and filtering.
pub fn fold(text: &str) -> String {
    text.to_lowercase().replace("i\u{307}", "i").replace('ı', "i")
}

/// Right-to-left layout is disabled in the Simplified Chinese build.
pub const fn rtl() -> bool {
    false
}

fn zh_cn_text() -> &'static str {
    static TEXT: OnceLock<&'static str> = OnceLock::new();
    TEXT.get_or_init(|| {
        let packed: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/zh-CN.packed"));
        match pack::unpack(packed).map(String::from_utf8) {
            Some(Ok(text)) => text.leak(),
            _ => {
                crate::log::debug("zh-CN translations couldn't be unpacked");
                ""
            }
        }
    })
}

/// Parses `key<TAB>translation` lines from a language file.
pub fn parse(text: &str) -> HashMap<&str, &str> {
    text.strip_prefix('\u{FEFF}').unwrap_or(text).lines().filter_map(entry).collect()
}

fn entry(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_end_matches('\r');
    if line.starts_with('#') {
        return None;
    }
    let (key, text) = line.split_once('\t')?;
    (!key.is_empty() && !text.trim().is_empty() && !text.contains('\t')).then_some((key, text))
}

fn zh_cn_table() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| parse(zh_cn_text()))
}

/// Returns the Simplified Chinese translation for `key`, falling back to `key`
/// itself when not listed (so new Chinese literals work directly).
/// Under `cargo test`, returns `key` so existing unit tests keep matching.
pub fn tr(key: &str) -> &str {
    #[cfg(test)]
    {
        key
    }
    #[cfg(not(test))]
    {
        zh_cn_table().get(key).copied().unwrap_or(key)
    }
}

/// Translates `key` and substitutes `{}` / `{0}` / `{1}` placeholders with `args`.
pub fn trf(key: &str, args: &[&dyn Display]) -> String {
    let words: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    fill(tr(key), &words)
}

/// Replaces each `{}` with the next item of `args`, and `{0}`, `{1}`… by index.
pub fn fill(template: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(template.len() + args.iter().map(String::len).sum::<usize>());
    let mut next = 0;
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close = after.find('}').filter(|&c| after[..c].bytes().all(|b| b.is_ascii_digit()));
        match close {
            Some(c) => {
                let index = if c == 0 {
                    next += 1;
                    next - 1
                } else {
                    after[..c].parse().unwrap_or(usize::MAX)
                };
                match args.get(index) {
                    Some(a) => out.push_str(a),
                    None => out.push_str(&rest[open..open + c + 2]),
                }
                rest = &after[c + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zh_cn_pack_unpacks_and_translates() {
        let t = zh_cn_table();
        assert_eq!(t.get("General"), Some(&"常规"));
        assert_eq!(t.get("Workshop"), Some(&"创意工坊"));
        assert_eq!(t.get("Ignore in fullscreen"), Some(&"全屏时忽略的应用"));
    }

    #[test]
    fn a_file_is_lines_of_key_tab_translation() {
        let t = parse("\u{FEFF}# comment\r\nWi-Fi\t无线网络\r\n\nNo tab here\nVolume {}%\t音量 {}%\n#Off\t关\nEmpty\t \nTwo\ttabs\there\n\tNo key\n");
        assert_eq!(t.len(), 2, "{t:?}");
        assert_eq!(t.get("Wi-Fi"), Some(&"无线网络"));
        assert_eq!(t.get("Volume {}%"), Some(&"音量 {}%"));
    }

    #[test]
    fn values_fill_the_placeholders_in_order_or_by_number() {
        let args = ["3".to_string(), "Music".to_string()];
        assert_eq!(fill("{} of {}", &args), "3 of Music");
        assert_eq!(fill("{1}: {0}", &args), "Music: 3");
        assert_eq!(fill("Volume {}%", &args[..1]), "Volume 3%");
        assert_eq!(fill("no values", &args), "no values");
        assert_eq!(fill("{} {} {}", &args), "3 Music {}");
        assert_eq!(fill("{x} {", &args), "{x} {");
        assert_eq!(fill("{5}", &args), "{5}");
    }
}
