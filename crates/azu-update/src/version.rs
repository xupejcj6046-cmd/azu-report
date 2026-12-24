//! Version strings like `12.0.2-azu.3` or `1.0.0-rc.4-zhtw.10`, compared piece by
//! piece: runs of digits as numbers, runs of letters as text. A version that has
//! every piece of another one plus more is the newer one (`1.0` < `1.0-azu.1`),
//! except for test builds: `alpha`, `beta`, `rc`, `pre`, `preview`, `dev`,
//! `nightly` come before the release (`1.0.0-rc.1` < `1.0.0` < `1.0.0-azu.1`).

use std::cmp::Ordering;

/// Only letters, digits and `.-+`, at most 64 characters.
pub fn is_valid(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        && v.bytes().any(|b| b.is_ascii_digit())
}

#[derive(Debug, PartialEq, Eq)]
enum Piece<'a> {
    Num(u64),
    Text(&'a str),
}

fn pieces(v: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let s = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            out.push(Piece::Num(v[s..i].parse().unwrap_or(u64::MAX)));
        } else if b[i].is_ascii_alphabetic() {
            let s = i;
            while i < b.len() && b[i].is_ascii_alphabetic() {
                i += 1;
            }
            out.push(Piece::Text(&v[s..i]));
        } else {
            i += 1;
        }
    }
    out
}

fn test_build(p: Option<&Piece<'_>>) -> bool {
    matches!(p, Some(Piece::Text(t)) if ["alpha", "beta", "rc", "pre", "preview", "dev", "nightly"]
        .iter()
        .any(|w| t.eq_ignore_ascii_case(w)))
}

pub fn compare(a: &str, b: &str) -> Ordering {
    let (pa, pb) = (pieces(a), pieces(b));
    for (x, y) in pa.iter().zip(pb.iter()) {
        let o = match (x, y) {
            (Piece::Num(x), Piece::Num(y)) => x.cmp(y),
            (Piece::Text(_), Piece::Text(_)) if test_build(Some(x)) != test_build(Some(y)) => {
                if test_build(Some(x)) {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (Piece::Text(x), Piece::Text(y)) => x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()),
            // A number after the same prefix counts as newer than a word.
            (Piece::Num(_), Piece::Text(_)) => Ordering::Greater,
            (Piece::Text(_), Piece::Num(_)) => Ordering::Less,
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    let n = pa.len().min(pb.len());
    if test_build(pa.get(n)) {
        return Ordering::Less;
    }
    if test_build(pb.get(n)) {
        return Ordering::Greater;
    }
    pa.len().cmp(&pb.len())
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare(candidate, current) == Ordering::Greater
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_compare_as_numbers() {
        assert!(is_newer("12.0.2-azu.10", "12.0.2-azu.9"));
        assert!(is_newer("12.1.0-azu.1", "12.0.9-azu.9"));
        assert!(is_newer("1.0.0-rc.4-zhtw.10", "1.0.0-rc.4-zhtw.9"));
        assert!(is_newer("0.5.0-azu2", "0.5.0-azu1"));
        assert!(is_newer("1.0-azu.1", "1.0"));
    }

    #[test]
    fn same_or_older_is_not_newer() {
        assert!(!is_newer("12.0.2-azu.3", "12.0.2-azu.3"));
        assert!(!is_newer("12.0.2-azu.2", "12.0.2-azu.3"));
        assert!(!is_newer("1.0.0", "1.0.0-azu.1"));
        assert!(!is_newer("1.0.0-RC.1", "1.0.0-rc.1"));
    }

    #[test]
    fn test_builds_come_before_the_release() {
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("1.0.0-rc.1", "1.0.0"));
        assert!(is_newer("1.0.0-rc.2", "1.0.0-rc.1"));
        assert!(is_newer("1.0.0-zhtw.1", "1.0.0-rc.4-zhtw.9"));
        assert!(!is_newer("1.0.0-rc.4-zhtw.9", "1.0.0-zhtw.1"));
        assert!(is_newer("1.0.0-rc.4-zhtw.9", "1.0.0-rc.4"));
        assert!(is_newer("1.0.0-azu.1", "1.0.0-beta.3"));
    }

    #[test]
    fn odd_strings_are_refused() {
        for bad in ["", "abc", "1.0 beta", "1.0/../x", &"1".repeat(65)] {
            assert!(!is_valid(bad), "{bad}");
        }
        assert!(is_valid("12.0.2-zhtw.1"));
        assert!(is_valid("1.0.0+build.5"));
    }
}
