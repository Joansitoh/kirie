//! Finds e-mail addresses and phone numbers in recognized text for "quick redact".
//!
//! The matchers work on byte ranges of a line string; [`sensitive_boxes`] rebuilds each OCR line
//! as text, runs them and maps every match back to the boxes of the words it touches.

use std::ops::Range;

use crate::textsel::{OcrText, RectF};

const LEADING_PUNCT: &[char] = &['<', '(', '[', '{', '"', '\'', '«', '“', '‘'];
const TRAILING_PUNCT: &[char] = &['>', ')', ']', '}', '"', '\'', '.', ',', ';', ':', '!', '?', '»', '”', '’'];

fn is_email(s: &str) -> bool {
    let mut parts = s.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || local.starts_with('.') || local.ends_with('.') {
        return false;
    }
    if !local.chars().all(|c| c.is_alphanumeric() || "._%+-".contains(c) || c == '_') {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let label_ok = |l: &&str| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_alphanumeric() || c == '-')
    };
    if !labels.iter().all(label_ok) {
        return false;
    }
    let tld = labels[labels.len() - 1];
    tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic)
}

/// Byte ranges of e-mail addresses in `s` (surrounding punctuation excluded).
pub fn find_emails(s: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    for token in s.split_whitespace() {
        // `split_whitespace` yields sub-slices of `s`, so the offset is the pointer distance.
        let start = token.as_ptr() as usize - s.as_ptr() as usize;
        let lead = token.len() - token.trim_start_matches(LEADING_PUNCT).len();
        let core = token[lead..].trim_end_matches(TRAILING_PUNCT);
        if core.contains('@') && is_email(core) {
            out.push(start + lead..start + lead + core.len());
        }
    }
    out
}

fn is_phone_sep(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '(' | ')' | '-' | '.' | '/' | '–')
}

/// Splits a candidate into digit groups and the separator strings between them.
fn digit_groups(s: &str) -> (Vec<&str>, Vec<&str>) {
    let mut groups = Vec::new();
    let mut seps = Vec::new();
    let mut i = 0;
    let b = s.as_bytes();
    while i < b.len() {
        let st = i;
        if b[i].is_ascii_digit() {
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            groups.push(&s[st..i]);
        } else {
            while i < b.len() && !b[i].is_ascii_digit() {
                i += 1;
            }
            if !groups.is_empty() && i < b.len() {
                seps.push(s[st..i].trim_matches(|c: char| c == '(' || c == ')'));
            }
        }
    }
    (groups, seps)
}

/// `d-m-y`, `y-m-d` and similar with one repeated separator.
fn looks_like_date(groups: &[&str], seps: &[&str]) -> bool {
    groups.windows(3).zip(seps.windows(2)).any(|(g, s)| {
        let same = s[0] == s[1] && matches!(s[0], "-" | "." | "/");
        let (a, b, c) = (g[0].len(), g[1].len(), g[2].len());
        same && ((a == 4 && (1..=2).contains(&b) && (1..=2).contains(&c))
            || ((1..=2).contains(&a) && (1..=2).contains(&b) && (c == 2 || c == 4)))
    })
}

fn looks_like_ip(groups: &[&str], seps: &[&str]) -> bool {
    groups.len() == 4 && seps.iter().all(|s| *s == ".") && groups.iter().all(|g| g.len() <= 3)
}

fn accept_phone(cand: &str) -> bool {
    let digits = cand.chars().filter(|c| c.is_ascii_digit()).count();
    let (groups, seps) = digit_groups(cand);
    if looks_like_date(&groups, &seps) || looks_like_ip(&groups, &seps) {
        return false;
    }
    if cand.starts_with('+') {
        (7..=15).contains(&digits)
    } else if (9..=15).contains(&digits) {
        true
    } else {
        (7..=8).contains(&digits) && (cand.contains('-') || cand.contains('('))
    }
}

/// Byte ranges of phone numbers in `s`: 7 to 15 digits with the usual separators, an optional
/// leading `+`, and not part of a longer word, date or address.
pub fn find_phones(s: &str) -> Vec<Range<usize>> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (_, c) = chars[i];
        let prev_alnum = i > 0 && chars[i - 1].1.is_alphanumeric();
        let starts = c.is_ascii_digit() || ((c == '+' || c == '(') && i + 1 < chars.len());
        if !starts || prev_alnum {
            i += 1;
            continue;
        }
        // Extend over digits and short separator runs.
        let mut j = i + 1;
        let mut last_digit = if c.is_ascii_digit() { Some(i) } else { None };
        let mut sep_run = 0;
        while j < chars.len() {
            let cj = chars[j].1;
            if cj.is_ascii_digit() {
                sep_run = 0;
                last_digit = Some(j);
            } else if is_phone_sep(cj) {
                sep_run += 1;
                if sep_run > 2 {
                    break;
                }
            } else {
                break;
            }
            j += 1;
        }
        let Some(end) = last_digit else {
            i += 1;
            continue;
        };
        let next_alnum = chars.get(end + 1).map(|(_, c)| c.is_alphanumeric()).unwrap_or(false);
        let (b0, b1) = (chars[i].0, chars[end].0 + chars[end].1.len_utf8());
        if !next_alnum && accept_phone(&s[b0..b1]) {
            out.push(b0..b1);
        }
        i = end + 1;
    }
    out
}

/// Boxes (image coordinates) covering every e-mail address and phone number, one per match.
pub fn sensitive_boxes(text: &OcrText) -> Vec<RectF> {
    let mut out = Vec::new();
    for range in &text.lines {
        let mut line = String::new();
        let mut spans = Vec::new();
        for i in range.clone() {
            if !line.is_empty() {
                line.push(' ');
            }
            let st = line.len();
            line.push_str(&text.words[i].text);
            spans.push((st..line.len(), i));
        }
        let matches = find_emails(&line).into_iter().chain(find_phones(&line));
        for m in matches {
            let rect = spans
                .iter()
                .filter(|(sp, _)| sp.start < m.end && m.start < sp.end)
                .map(|(_, i)| text.words[*i].rect)
                .reduce(|a, b| a.union(&b));
            if let Some(r) = rect {
                out.push(r);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emails(s: &str) -> Vec<&str> {
        find_emails(s).into_iter().map(|r| &s[r]).collect()
    }

    fn phones(s: &str) -> Vec<&str> {
        find_phones(s).into_iter().map(|r| &s[r]).collect()
    }

    #[test]
    fn finds_emails() {
        assert_eq!(emails("Write to ana@example.com today"), vec!["ana@example.com"]);
        assert_eq!(emails("(info.sales+es@mail.example.org)."), vec!["info.sales+es@mail.example.org"]);
        assert_eq!(emails("<ana@example.com>, bo_b@test.example.es;"), vec!["ana@example.com", "bo_b@test.example.es"]);
    }

    #[test]
    fn rejects_non_emails() {
        assert!(emails("@handle and a@b and user@localhost").is_empty());
        assert!(emails("ana@@example.com x@example.c0m .a@example.com").is_empty());
        assert!(emails("price 3@5.00 and a@-bad.com").is_empty());
    }

    #[test]
    fn finds_phones() {
        assert_eq!(phones("Call +34 600 000 000 now"), vec!["+34 600 000 000"]);
        assert_eq!(phones("Tel: (555) 010-0199."), vec!["(555) 010-0199"]);
        assert_eq!(phones("móvil 600000000"), vec!["600000000"]);
        assert_eq!(phones("ext 555-0123"), vec!["555-0123"]);
        assert_eq!(phones("+34 600 000 000 / +34 611 111 111"), vec!["+34 600 000 000", "+34 611 111 111"]);
        assert_eq!(phones("+44 20 7946 0000"), vec!["+44 20 7946 0000"]);
    }

    #[test]
    fn rejects_non_phones() {
        assert!(phones("on 2026-12-18 at 10:30").is_empty());
        assert!(phones("18/12/2026 and 18.12.26").is_empty());
        assert!(phones("server 192.168.100.200").is_empty());
        assert!(phones("total 1 000 000 and 1234567").is_empty());
        assert!(phones("order AB123456789 and 123456789XY").is_empty());
        assert!(phones("version 10.0.26200").is_empty());
        assert!(phones("IBAN ES91 2100 0418 4502 0005 1332").is_empty());
    }

    #[test]
    fn maps_matches_to_word_boxes() {
        let w = |t: &str, x: f32| (t.to_string(), RectF::new(x, 0.0, 10.0, 8.0));
        let text = OcrText::from_lines(vec![
            vec![w("Tel", 0.0), w("+34", 12.0), w("600", 24.0), w("000", 36.0), w("000", 48.0)],
            vec![w("mail:", 0.0), w("ana@example.com", 20.0)],
            vec![w("nothing", 0.0), w("here", 12.0)],
        ]);
        let b = sensitive_boxes(&text);
        assert_eq!(b, vec![RectF::new(12.0, 0.0, 46.0, 8.0), RectF::new(20.0, 0.0, 10.0, 8.0)]);
    }
}
