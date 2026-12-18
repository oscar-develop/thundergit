//! Who wrote each line of a file: `git blame --porcelain`.

use std::collections::HashMap;
use std::path::Path;

use crate::cli::{Call, Git};
use crate::error::GitError;
use crate::model::Oid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    pub id: Oid,
    pub author: String,
    pub time: i64,
    pub summary: String,
    pub line: u32,
    pub text: String,
    /// The first line of a run from the same commit.
    pub first: bool,
}

pub async fn read(
    git: &Git,
    dir: &Path,
    path: &str,
    rev: Option<&str>,
) -> Result<Vec<BlameLine>, GitError> {
    let mut call = Call::read(["blame", "--porcelain"]);
    if let Some(rev) = rev {
        call = call.arg(rev);
    }
    let output = git.ok(dir, call.args(["--", path])).await?;
    Ok(parse(&output.stdout_text()))
}

pub fn parse(text: &str) -> Vec<BlameLine> {
    #[derive(Clone, Default)]
    struct Info {
        author: String,
        time: i64,
        summary: String,
    }
    let mut known: HashMap<Oid, Info> = HashMap::new();
    let mut out: Vec<BlameLine> = Vec::new();
    let mut current: Option<(Oid, u32)> = None;
    let mut info = Info::default();
    for line in text.lines() {
        if let Some(code) = line.strip_prefix('\t') {
            let Some((id, number)) = current.take() else {
                continue;
            };
            let entry = known.entry(id).or_insert_with(|| info.clone()).clone();
            let first = out.last().is_none_or(|l| l.id != id);
            out.push(BlameLine {
                id,
                author: entry.author,
                time: entry.time,
                summary: entry.summary,
                line: number,
                text: code.to_owned(),
                first,
            });
            info = Info::default();
            continue;
        }
        let mut parts = line.splitn(2, ' ');
        let key = parts.next().unwrap_or_default();
        let value = parts.next().unwrap_or_default();
        if key.len() == 40
            && let Ok(id) = Oid::from_hex(key.as_bytes())
        {
            let number = value
                .split(' ')
                .nth(1)
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            current = Some((id, number));
            if let Some(existing) = known.get(&id) {
                info = existing.clone();
            }
            continue;
        }
        match key {
            "author" => value.clone_into(&mut info.author),
            "author-time" => info.time = value.parse().unwrap_or(0),
            "summary" => value.clone_into(&mut info.summary),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain() {
        let a = "a".repeat(40);
        let text = format!(
            "{a} 1 1 2\nauthor Ana\nauthor-time 100\nsummary First\nfilename f\n\tline one\n{a} 2 2\n\tline two\n"
        );
        let lines = parse(&text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].author, "Ana");
        assert_eq!(lines[1].summary, "First");
        assert_eq!((lines[1].line, lines[1].first), (2, false));
        assert_eq!(lines[1].text, "line two");
    }
}
