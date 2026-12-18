//! Lanes of the commit graph, computed row by row as the history arrives.
//!
//! Each row knows which lane its commit sits in and which lines cross it. The lanes are kept
//! between rows, so the graph of a page doesn't need the ones before it to be redrawn, and a
//! history of millions of commits is laid out in a single pass.

use std::collections::HashMap;

use crate::model::Oid;

/// How many colours the interface has for the lanes; `Segment::color` goes up to this.
pub const COLORS: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentKind {
    /// A line that goes straight through the row, top to bottom, in lane `from`.
    Pass,
    /// From lane `from` at the top of the row to the commit, in lane `to`.
    Join,
    /// From the commit, in lane `from`, to lane `to` at the bottom of the row.
    Fork,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub kind: SegmentKind,
    pub from: u16,
    pub to: u16,
    pub color: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphRow {
    /// Lane of the commit.
    pub lane: u16,
    pub color: u8,
    pub segments: Vec<Segment>,
    /// Lanes in use in this row, to size the column.
    pub width: u16,
    /// A merge commit (two parents or more).
    pub merge: bool,
}

/// The state between rows.
#[derive(Default)]
pub struct GraphBuilder {
    /// The commit each lane is waiting for.
    lanes: Vec<Option<Oid>>,
    colors: Vec<u8>,
    next_color: u8,
    /// Commits already placed, to know a parent that arrived before its child.
    seen: HashMap<Oid, ()>,
}

impl GraphBuilder {
    fn new_color(&mut self) -> u8 {
        let color = self.next_color;
        self.next_color = (self.next_color + 1) % COLORS;
        color
    }

    fn free_lane(&mut self) -> usize {
        match self.lanes.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                self.lanes.push(None);
                self.colors.push(0);
                self.lanes.len() - 1
            }
        }
    }

    /// Places a commit and gives its row.
    pub fn push(&mut self, id: Oid, parents: &[Oid]) -> GraphRow {
        let mut segments = Vec::new();
        let waiting: Vec<usize> = self
            .lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| **l == Some(id))
            .map(|(i, _)| i)
            .collect();
        let lane = match waiting.first() {
            Some(&lane) => lane,
            None => {
                let lane = self.free_lane();
                self.colors[lane] = self.new_color();
                lane
            }
        };
        let color = self.colors[lane];
        let before = self.lanes.len();

        // Lines that come down into the commit, and the others that go straight through.
        for (i, expected) in self.lanes.iter().enumerate() {
            let Some(expected) = expected else { continue };
            let i16 = to_u16(i);
            if *expected == id {
                // The lane of the commit is drawn as two halves: in and out.
                segments.push(Segment {
                    kind: SegmentKind::Join,
                    from: i16,
                    to: to_u16(lane),
                    color: self.colors[i],
                });
            } else {
                segments.push(Segment {
                    kind: SegmentKind::Pass,
                    from: i16,
                    to: i16,
                    color: self.colors[i],
                });
            }
        }
        for &i in &waiting {
            self.lanes[i] = None;
        }
        self.seen.insert(id, ());

        // Lines that go out to the parents.
        for (n, parent) in parents.iter().enumerate() {
            if self.seen.contains_key(parent) {
                // Out of order (clock skew): the parent is already above.
                continue;
            }
            let existing = self.lanes.iter().position(|l| *l == Some(*parent));
            let (target, line_color) = match existing {
                Some(j) => (j, self.colors[j]),
                None if n == 0 && self.lanes[lane].is_none() => {
                    self.lanes[lane] = Some(*parent);
                    self.colors[lane] = color;
                    (lane, color)
                }
                None => {
                    let j = self.free_lane();
                    let c = self.new_color();
                    self.lanes[j] = Some(*parent);
                    self.colors[j] = c;
                    (j, c)
                }
            };
            segments.push(Segment {
                kind: SegmentKind::Fork,
                from: to_u16(lane),
                to: to_u16(target),
                color: if n == 0 { color } else { line_color },
            });
        }
        while self.lanes.last().is_some_and(Option::is_none) {
            self.lanes.pop();
            self.colors.pop();
        }
        let width = before.max(self.lanes.len()).max(lane + 1);
        GraphRow {
            lane: to_u16(lane),
            color,
            segments,
            width: to_u16(width),
            merge: parents.len() > 1,
        }
    }
}

fn to_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes_or_panic(&[n; 20])
    }

    fn forks(row: &GraphRow) -> Vec<(u16, u16)> {
        row.segments
            .iter()
            .filter(|s| s.kind == SegmentKind::Fork)
            .map(|s| (s.from, s.to))
            .collect()
    }

    /// ```text
    /// 5   merge of 4 and 3
    /// |\
    /// 4 | main
    /// | 3 feature
    /// |/
    /// 2
    /// 1
    /// ```
    #[test]
    fn a_merge_opens_and_closes_a_lane() {
        let mut g = GraphBuilder::default();
        let r5 = g.push(oid(5), &[oid(4), oid(3)]);
        assert_eq!((r5.lane, r5.merge), (0, true));
        assert_eq!(forks(&r5), [(0, 0), (0, 1)]);
        let r4 = g.push(oid(4), &[oid(2)]);
        assert_eq!(r4.lane, 0);
        // Lane 1 goes straight through row 4.
        assert!(
            r4.segments
                .iter()
                .any(|s| s.kind == SegmentKind::Pass && s.from == 1)
        );
        let r3 = g.push(oid(3), &[oid(2)]);
        assert_eq!(r3.lane, 1);
        // Its parent is already expected in lane 0: the line goes there.
        assert_eq!(forks(&r3), [(1, 0)]);
        let r2 = g.push(oid(2), &[oid(1)]);
        assert_eq!((r2.lane, r2.width), (0, 1));
        let r1 = g.push(oid(1), &[]);
        assert_eq!(r1.lane, 0);
        assert!(forks(&r1).is_empty());
    }

    #[test]
    fn two_tips_get_two_lanes_and_colours() {
        let mut g = GraphBuilder::default();
        let a = g.push(oid(9), &[oid(1)]);
        let b = g.push(oid(8), &[oid(1)]);
        assert_eq!((a.lane, b.lane), (0, 1));
        assert_ne!(a.color, b.color);
        // The second tip joins the lane that already waits for the root.
        assert_eq!(forks(&b), [(1, 0)]);
        let root = g.push(oid(1), &[]);
        assert_eq!(root.lane, 0);
        let joins = root
            .segments
            .iter()
            .filter(|s| s.kind == SegmentKind::Join)
            .count();
        assert_eq!((joins, root.width), (1, 1));
    }

    #[test]
    fn a_parent_seen_before_its_child_leaves_no_dangling_lane() {
        let mut g = GraphBuilder::default();
        g.push(oid(1), &[]);
        let row = g.push(oid(2), &[oid(1)]);
        assert!(forks(&row).is_empty());
        assert_eq!(row.width, 1);
    }
}
