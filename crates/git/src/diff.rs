//! Differences of one file: from git's unified diff, parsed into hunks and lines, with the
//! changes inside each line and the patches that stage, unstage or discard a selection.

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use similar::{Algorithm, ChangeTag};
use tokio_util::sync::CancellationToken;

use crate::cli::{Call, Git};
use crate::error::GitError;
use crate::model::Oid;

/// Beyond this the diff is cut and a notice is shown: drawing it would cost more than it's worth.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_LINES: usize = 60_000;
/// Git's empty tree: what a root commit is compared with.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Which two versions of a file are compared.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DiffTarget {
    /// Working tree against the index.
    Unstaged { path: String, untracked: bool },
    /// Index against HEAD.
    Staged { path: String },
    /// Working tree against HEAD: what staging or unstaging the whole file will leave.
    Head {
        path: String,
        old_path: Option<String>,
    },
    /// A commit against its first parent (or nothing, for the first commit).
    Commit {
        id: Oid,
        parent: Option<Oid>,
        path: String,
        old_path: Option<String>,
    },
    /// Two revisions, or a revision and the working tree (`to: None`).
    Range {
        from: String,
        to: Option<String>,
        path: String,
        old_path: Option<String>,
    },
}

impl DiffTarget {
    pub fn path(&self) -> &str {
        match self {
            Self::Unstaged { path, .. }
            | Self::Staged { path }
            | Self::Head { path, .. }
            | Self::Commit { path, .. }
            | Self::Range { path, .. } => path,
        }
    }

    /// The old and new revision of the file, for showing images and binary sizes.
    /// `None` means the working tree; `Some("")` the index.
    pub fn sides(&self) -> (Option<String>, Option<String>) {
        match self {
            Self::Unstaged { .. } => (Some(String::new()), None),
            Self::Staged { .. } => (Some("HEAD".into()), Some(String::new())),
            Self::Head { .. } => (Some("HEAD".into()), None),
            Self::Commit { id, parent, .. } => {
                (parent.map(|p| p.to_string()), Some(id.to_string()))
            }
            Self::Range { from, to, .. } => (Some(from.clone()), to.clone()),
        }
    }

    /// Whether it is about the changes not committed yet, and not about the history.
    pub fn uncommitted(&self) -> bool {
        matches!(
            self,
            Self::Unstaged { .. } | Self::Staged { .. } | Self::Head { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DiffOptions {
    pub context: u32,
    pub ignore_whitespace: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            context: 3,
            ignore_whitespace: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    /// `\ No newline at end of file`, about the line before it.
    NoNewline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
    /// Bytes of `text` that changed against the paired line, to highlight them.
    pub changed: Vec<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub header: String,
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    /// The lines before the first hunk (`diff --git`, `index`, `---`, `+++`…), for patches.
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
    pub binary: bool,
    pub new_file: bool,
    pub deleted_file: bool,
    /// It was bigger than `MAX_BYTES` or `MAX_LINES` and only the beginning is here.
    pub truncated: bool,
}

impl FileDiff {
    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty() && !self.binary
    }

    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|h| h.lines.len() + 1).sum()
    }
}

fn args(target: &DiffTarget, options: DiffOptions) -> Vec<String> {
    let mut args = vec![
        // Without this it writes the index, and staging at that moment fails: it is locked.
        "-c".to_owned(),
        "diff.autoRefreshIndex=false".into(),
        "diff".into(),
        "--no-ext-diff".into(),
        "--no-color".into(),
        format!("-U{}", options.context),
    ];
    if options.ignore_whitespace {
        args.push("-w".into());
    }
    let paths = |path: &str, old: &Option<String>| -> Vec<String> {
        let mut out = vec!["--".to_owned()];
        if let Some(old) = old
            && old != path
        {
            out.push(old.clone());
        }
        out.push(path.to_owned());
        out
    };
    match target {
        DiffTarget::Unstaged {
            path,
            untracked: true,
        } => {
            args.extend([
                "--no-index".into(),
                "--".into(),
                "/dev/null".into(),
                path.clone(),
            ]);
        }
        DiffTarget::Unstaged { path, .. } => args.extend(["--".into(), path.clone()]),
        DiffTarget::Staged { path } => args.extend(["--cached".into(), "--".into(), path.clone()]),
        DiffTarget::Head { path, old_path } => {
            args.extend(["-M".into(), "HEAD".into()]);
            args.extend(paths(path, old_path));
        }
        DiffTarget::Commit {
            id,
            parent,
            path,
            old_path,
        } => {
            args.push("-M".into());
            args.push(parent.map_or_else(|| EMPTY_TREE.to_owned(), |p| p.to_string()));
            args.push(id.to_string());
            args.extend(paths(path, old_path));
        }
        DiffTarget::Range {
            from,
            to,
            path,
            old_path,
        } => {
            args.push("-M".into());
            args.push(from.clone());
            if let Some(to) = to {
                args.push(to.clone());
            }
            args.extend(paths(path, old_path));
        }
    }
    args
}

/// Whether git only warned (or wrote nothing) on stderr. A warning can span several lines, so
/// what matters is that the text starts with one and has no `error:`/`fatal:` line.
fn only_warnings(stderr: &str) -> bool {
    let text = stderr.trim();
    text.is_empty()
        || (text.starts_with("warning:")
            && !text
                .lines()
                .any(|l| l.starts_with("error:") || l.starts_with("fatal:")))
}

/// Runs the diff and parses it, cutting it if it's huge.
pub async fn read(
    git: &Git,
    dir: &Path,
    target: &DiffTarget,
    options: DiffOptions,
) -> Result<FileDiff, GitError> {
    let cancel = CancellationToken::new();
    let mut bytes = Vec::new();
    let mut truncated = false;
    let call = Call::read(args(target, options))
        // A name like `[id].tsx` is a file, not a pattern.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .cancel(Some(cancel.clone()));
    let result = git
        .stream(dir, call, |chunk| {
            if truncated {
                return;
            }
            bytes.extend_from_slice(chunk);
            if bytes.len() > MAX_BYTES {
                truncated = true;
                cancel.cancel();
            }
        })
        .await;
    match result {
        Ok(output) => {
            // `--no-index` ends with 1 when there are differences, and may warn about line endings
            // (`LF will be replaced by CRLF`) without anything being wrong.
            let fine =
                output.success() || (output.code == Some(1) && only_warnings(&output.stderr));
            if !fine {
                return Err(GitError::Failed {
                    command: "diff".into(),
                    code: output.code,
                    output: output.stderr,
                });
            }
        }
        Err(GitError::Cancelled) if truncated => {}
        Err(e) => return Err(e),
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut diff = parse(&text, target.path());
    diff.truncated |= truncated;
    Ok(diff)
}

fn parse_range(text: &str) -> (u32, u32) {
    let mut parts = text.splitn(2, ',');
    let start = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let count = parts.next().map_or(1, |s| s.parse().unwrap_or(0));
    (start, count)
}

/// Parses the unified diff of a single file.
pub fn parse(text: &str, path: &str) -> FileDiff {
    let mut diff = FileDiff {
        path: path.to_owned(),
        ..FileDiff::default()
    };
    let mut lines_seen = 0;
    let (mut old_no, mut new_no) = (0, 0);
    for line in text.split_inclusive('\n') {
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("@@ ") {
            // @@ -a,b +c,d @@ context
            let mut ranges = rest.split(' ');
            let old = ranges.next().unwrap_or("-0").trim_start_matches('-');
            let new = ranges.next().unwrap_or("+0").trim_start_matches('+');
            let (old_start, old_count) = parse_range(old);
            let (new_start, new_count) = parse_range(new);
            old_no = old_start;
            new_no = new_start;
            diff.hunks.push(Hunk {
                header: line.to_owned(),
                old_start,
                old_count,
                new_start,
                new_count,
                lines: Vec::new(),
            });
            continue;
        }
        let Some(hunk) = diff.hunks.last_mut() else {
            if line.starts_with("Binary files") || line.starts_with("GIT binary patch") {
                diff.binary = true;
            }
            if line.starts_with("new file mode") {
                diff.new_file = true;
            }
            if line.starts_with("deleted file mode") {
                diff.deleted_file = true;
            }
            diff.header.push(line.to_owned());
            continue;
        };
        if lines_seen >= MAX_LINES {
            diff.truncated = true;
            break;
        }
        lines_seen += 1;
        let (kind, rest) = match line.as_bytes().first() {
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            Some(b'\\') => (LineKind::NoNewline, line),
            Some(b' ') => (LineKind::Context, &line[1..]),
            // A new file starts (a diff of several): not expected here.
            Some(b'd') if line.starts_with("diff --git") => break,
            _ => (LineKind::Context, line),
        };
        let (old, new) = match kind {
            LineKind::Context => {
                old_no += 1;
                new_no += 1;
                (Some(old_no - 1), Some(new_no - 1))
            }
            LineKind::Added => {
                new_no += 1;
                (None, Some(new_no - 1))
            }
            LineKind::Removed => {
                old_no += 1;
                (Some(old_no - 1), None)
            }
            LineKind::NoNewline => (None, None),
        };
        hunk.lines.push(DiffLine {
            kind,
            old,
            new,
            text: rest.to_owned(),
            changed: Vec::new(),
        });
    }
    for hunk in &mut diff.hunks {
        mark_intraline(&mut hunk.lines);
    }
    diff
}

/// Pairs each block of removed lines with the added lines after it and marks the words that
/// differ, as SourceTree does.
fn mark_intraline(lines: &mut [DiffLine]) {
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind != LineKind::Removed {
            i += 1;
            continue;
        }
        let start = i;
        while i < lines.len() && lines[i].kind == LineKind::Removed {
            i += 1;
        }
        let removed = start..i;
        while i < lines.len() && lines[i].kind == LineKind::NoNewline {
            i += 1;
        }
        let added_start = i;
        while i < lines.len() && lines[i].kind == LineKind::Added {
            i += 1;
        }
        let pairs = removed.len().min(i - added_start);
        for k in 0..pairs {
            let (old, new) = intraline(&lines[start + k].text, &lines[added_start + k].text);
            lines[start + k].changed = old;
            lines[added_start + k].changed = new;
        }
    }
}

/// Byte ranges that changed in each of two versions of a line. Lines that share almost
/// nothing get no marks: everything would be highlighted.
pub fn intraline(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old.len() > 2000 || new.len() > 2000 {
        return (Vec::new(), Vec::new());
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let (mut at_old, mut at_new) = (0, 0);
    let mut equal = 0;
    for (tag, text) in similar::utils::diff_words(Algorithm::Myers, old, new) {
        match tag {
            ChangeTag::Equal => {
                at_old += text.len();
                at_new += text.len();
                equal += text.trim().len();
            }
            ChangeTag::Delete => {
                push_range(&mut a, at_old..at_old + text.len());
                at_old += text.len();
            }
            ChangeTag::Insert => {
                push_range(&mut b, at_new..at_new + text.len());
                at_new += text.len();
            }
        }
    }
    let longest = old.trim().len().max(new.trim().len());
    if longest > 0 && equal * 4 < longest {
        return (Vec::new(), Vec::new());
    }
    (a, b)
}

fn push_range(ranges: &mut Vec<Range<usize>>, range: Range<usize>) {
    match ranges.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ => ranges.push(range),
    }
}

/// Lines chosen in a diff: `(hunk, line)`.
pub type Selection = BTreeSet<(usize, usize)>;

/// Every changed line of a hunk.
pub fn hunk_selection(diff: &FileDiff, hunk: usize) -> Selection {
    let Some(h) = diff.hunks.get(hunk) else {
        return Selection::new();
    };
    h.lines
        .iter()
        .enumerate()
        .filter(|(_, l)| matches!(l.kind, LineKind::Added | LineKind::Removed))
        .map(|(i, _)| (hunk, i))
        .collect()
}

/// A patch with only the selected lines.
///
/// `reverse` is for a patch that will be applied backwards (unstaging from the staged diff, or
/// discarding from the working tree one): then the lines added but not chosen stay as context
/// and the removed ones not chosen disappear. Forwards (staging) it's the other way round.
/// `None` if nothing selected changes anything.
pub fn build_patch(diff: &FileDiff, selection: &Selection, reverse: bool) -> Option<String> {
    let mut body = String::new();
    let mut any = false;
    let mut shift: i64 = 0;
    for (h, hunk) in diff.hunks.iter().enumerate() {
        let mut lines: Vec<(char, &str)> = Vec::new();
        let mut changes = false;
        let (mut old_count, mut new_count) = (0u32, 0u32);
        let mut kept_previous = true;
        for (i, line) in hunk.lines.iter().enumerate() {
            let chosen = selection.contains(&(h, i));
            let mark = match (line.kind, chosen) {
                (LineKind::Context, _) => Some(' '),
                (LineKind::Added, true) => Some('+'),
                (LineKind::Removed, true) => Some('-'),
                (LineKind::Added, false) => reverse.then_some(' '),
                (LineKind::Removed, false) => (!reverse).then_some(' '),
                (LineKind::NoNewline, _) => {
                    if kept_previous {
                        lines.push(('\\', line.text.as_str()));
                    }
                    continue;
                }
            };
            kept_previous = mark.is_some();
            let Some(mark) = mark else { continue };
            match mark {
                '+' => {
                    new_count += 1;
                    changes = true;
                }
                '-' => {
                    old_count += 1;
                    changes = true;
                }
                _ => {
                    old_count += 1;
                    new_count += 1;
                }
            }
            lines.push((mark, line.text.as_str()));
        }
        if !changes {
            continue;
        }
        any = true;
        // The new start moves with the lines the hunks before it added or removed.
        let new_start = (i64::from(hunk.old_start) + shift).max(0);
        let new_start = if new_count == 0 && new_start > 0 {
            new_start
        } else {
            new_start.max(1)
        };
        shift += i64::from(new_count) - i64::from(old_count);
        let old_start = if old_count == 0 {
            hunk.old_start
        } else {
            hunk.old_start.max(1)
        };
        body.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for (mark, text) in lines {
            if mark == '\\' {
                body.push_str(text);
            } else {
                body.push(mark);
                body.push_str(text);
            }
            body.push('\n');
        }
    }
    if !any {
        return None;
    }
    let mut patch = String::new();
    for line in &diff.header {
        // `index` lines carry hashes that no longer match a partial patch.
        if line.starts_with("index ") {
            continue;
        }
        patch.push_str(line);
        patch.push('\n');
    }
    if !diff.header.iter().any(|l| l.starts_with("--- ")) {
        let path = &diff.path;
        patch.push_str(&format!("--- a/{path}\n+++ b/{path}\n"));
    }
    patch.push_str(&body);
    Some(patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ending_warnings_are_not_failures() {
        assert!(only_warnings(""));
        assert!(only_warnings(
            "warning: in the working copy of 'a/b.java', LF will be replaced by CRLF\nthe next time Git touches it\n"
        ));
        assert!(!only_warnings("fatal: bad revision"));
        assert!(!only_warnings("warning: x\nerror: could not read"));
    }

    const SAMPLE: &str = "diff --git a/f.txt b/f.txt
index 1111111..2222222 100644
--- a/f.txt
+++ b/f.txt
@@ -1,4 +1,4 @@ fn main
 one
-two
+TWO
+two and a half
 three
-four
";

    #[test]
    fn hunks_lines_and_numbers() {
        let diff = parse(SAMPLE, "f.txt");
        assert_eq!(diff.header.len(), 4);
        let hunk = &diff.hunks[0];
        assert_eq!((hunk.old_start, hunk.old_count, hunk.new_start), (1, 4, 1));
        let kinds: Vec<_> = hunk.lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Context,
                LineKind::Removed,
                LineKind::Added,
                LineKind::Added,
                LineKind::Context,
                LineKind::Removed
            ]
        );
        assert_eq!((hunk.lines[1].old, hunk.lines[1].new), (Some(2), None));
        assert_eq!((hunk.lines[3].old, hunk.lines[3].new), (None, Some(3)));
        assert_eq!(hunk.lines[4].old, Some(3));
        // `two` → `TWO` share nothing: no marks, the whole line is the change.
        assert!(hunk.lines[1].changed.is_empty());
    }

    #[test]
    fn binary_and_new_files() {
        let diff = parse(
            "diff --git a/a.png b/a.png\nnew file mode 100644\nindex 0000000..1111111\nBinary files /dev/null and b/a.png differ\n",
            "a.png",
        );
        assert!(diff.binary && diff.new_file && diff.hunks.is_empty());
    }

    #[test]
    fn patches_with_a_selection() {
        let diff = parse(SAMPLE, "f.txt");
        // Staging only `+TWO`: `-two` stays as context, the other addition is left out.
        let patch = build_patch(&diff, &Selection::from([(0, 2)]), false).unwrap();
        assert!(
            patch.contains("@@ -1,4 +1,5 @@\n one\n two\n+TWO\n three\n four\n"),
            "{patch}"
        );
        assert!(!patch.contains("index "));
        // Unstaging the same line from a staged diff: the other addition becomes context.
        let patch = build_patch(&diff, &Selection::from([(0, 2)]), true).unwrap();
        assert!(
            patch.contains("@@ -1,3 +1,4 @@\n one\n+TWO\n two and a half\n three\n"),
            "{patch}"
        );
        assert_eq!(build_patch(&diff, &Selection::new(), false), None);
        assert_eq!(hunk_selection(&diff, 0).len(), 4);
    }

    #[test]
    fn unrelated_lines_get_no_marks() {
        let (a, b) = intraline("completely different", "zzz qqq xxx");
        assert!(a.is_empty() && b.is_empty());
        let (a, b) = intraline("let x = 1;", "let x = 2;");
        assert_eq!((a.len(), b.len()), (1, 1));
        assert_eq!((a[0].clone(), b[0].clone()), (8..10, 8..10));
    }
}
