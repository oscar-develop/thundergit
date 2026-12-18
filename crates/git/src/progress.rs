//! Progress lines that git prints on its error output while it works:
//!
//! ```text
//! Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s
//! remote: Counting objects: 100% (12/12), done.
//! ```

#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    /// What it's doing: `Receiving objects`. For a plain message, the message.
    pub phase: String,
    /// From 0 to 1, if known.
    pub fraction: Option<f32>,
    /// `450/1000`, `1.20 MiB | 2.00 MiB/s`…
    pub detail: String,
}

impl Progress {
    pub fn message(text: &str) -> Self {
        Self {
            phase: text.to_owned(),
            fraction: None,
            detail: String::new(),
        }
    }
}

/// `None` if the line isn't a progress line.
pub fn parse(line: &str) -> Option<Progress> {
    let line = line.trim();
    let line = line.strip_prefix("remote:").map_or(line, str::trim);
    let (phase, rest) = line.split_once(':')?;
    let phase = phase.trim();
    if phase.is_empty() || phase.len() > 60 {
        return None;
    }
    let rest = rest.trim();
    // `45% (450/1000), 1.20 MiB | 2.00 MiB/s` or `(450/1000)` or `450, done.`
    if let Some((percent, after)) = rest.split_once('%') {
        let value: f32 = percent.trim().parse().ok()?;
        let detail = after
            .trim()
            .trim_end_matches(", done.")
            .trim_start_matches(',')
            .trim()
            .trim_start_matches('(')
            .replacen(')', "", 1);
        return Some(Progress {
            phase: phase.to_owned(),
            fraction: Some((value / 100.0).clamp(0.0, 1.0)),
            detail: detail.trim().trim_start_matches(',').trim().to_owned(),
        });
    }
    let count = rest.trim_end_matches(", done.").trim();
    if !count.is_empty() && count.chars().all(|c| c.is_ascii_digit()) {
        return Some(Progress {
            phase: phase.to_owned(),
            fraction: None,
            detail: count.to_owned(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_counts_and_messages() {
        let p = parse("Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s").unwrap();
        assert_eq!(p.phase, "Receiving objects");
        assert_eq!(p.fraction, Some(0.45));
        assert_eq!(p.detail, "450/1000, 1.20 MiB | 2.00 MiB/s");

        let p = parse("remote: Counting objects: 100% (12/12), done.").unwrap();
        assert_eq!(p.phase, "Counting objects");
        assert_eq!(p.fraction, Some(1.0));
        assert_eq!(p.detail, "12/12");

        let p = parse("remote: Enumerating objects: 1234, done.").unwrap();
        assert_eq!((p.fraction, p.detail.as_str()), (None, "1234"));

        assert_eq!(parse("Cloning into 'demo'..."), None);
        assert_eq!(parse("fatal: repository not found"), None);
        assert_eq!(parse("error: something: 12 apples"), None);
    }
}
