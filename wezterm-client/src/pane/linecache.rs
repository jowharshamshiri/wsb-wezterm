//! The lines a client keeps of a pane it mirrors.

use lru::LruCache;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::time::Instant;
use wezterm_term::{Line, StableRowIndex};

#[derive(Debug)]
pub(super) enum LineEntry {
    // Up to date wrt. server and has been rendered at least once
    Line(Line),
    // Currently being downloaded from the server
    Fetching(Instant),
    // We have a version of the line locally and are treating it
    // as needing rendering because we are also in the process of
    // downloading a newer version from the server
    LineAndFetching(Line, Instant),
    // We have a local copy but it is stale and will need to be
    // fetched again
    Stale(Line),
}

impl LineEntry {
    pub(super) fn kind(&self) -> (&'static str, Option<Instant>) {
        match self {
            Self::Line(_) => ("Line", None),
            Self::Fetching(since) => ("Fetching", Some(*since)),
            Self::LineAndFetching(_, since) => ("LineAndFetching", Some(*since)),
            Self::Stale(_) => ("Stale", None),
        }
    }
}

/// Which of a pane's rows are kept.
#[derive(Debug, PartialEq)]
enum Kept {
    /// Any row, the least recently used going first: as many as `lines`, or
    /// as `fit_screen` needs when that is more.
    Recent { lines: NonZeroUsize },
    /// The rows of these ranges and no other.
    Rows([Range<StableRowIndex>; 2]),
}

/// A pane's mirrored lines, by their stable rows. It never holds a row it
/// does not keep (`keeps`).
pub(super) struct LineCache {
    lines: LruCache<StableRowIndex, LineEntry>,
    kept: Kept,
}

impl LineCache {
    /// Keeps the `lines` most recently used rows, whichever they are.
    pub(super) fn recent(lines: NonZeroUsize) -> Self {
        Self {
            lines: LruCache::new(lines),
            kept: Kept::Recent { lines },
        }
    }

    /// Has a cache of the most recently used rows hold two screens of `rows`
    /// rows at the least: the one shown, scrolled back, and the pane's own,
    /// which the server goes on sending. A screen that did not fit would lose
    /// rows while it is drawn, and fetch them again at every paint.
    pub(super) fn fit_screen(&mut self, rows: usize) {
        if let Kept::Recent { lines } = self.kept {
            let capacity = NonZeroUsize::new(rows * 2).map_or(lines, |two| two.max(lines));
            self.lines.resize(capacity);
        }
    }

    /// Keeps no row until `keep_rows` says which.
    pub(super) fn of_rows() -> Self {
        Self {
            lines: LruCache::unbounded(),
            kept: Kept::Rows([0..0, 0..0]),
        }
    }

    /// Keeps the rows of `rows` from now on, and drops every other.
    pub(super) fn keep_rows(&mut self, rows: [Range<StableRowIndex>; 2]) {
        let kept = Kept::Rows(rows);
        if self.kept == kept {
            return;
        }
        self.kept = kept;
        let dropped: Vec<StableRowIndex> = self
            .lines
            .iter()
            .map(|(row, _)| *row)
            .filter(|row| !self.keeps(*row))
            .collect();
        for row in dropped {
            self.lines.pop(&row);
        }
    }

    pub(super) fn keeps(&self, row: StableRowIndex) -> bool {
        match &self.kept {
            Kept::Recent { .. } => true,
            Kept::Rows(rows) => rows.iter().any(|range| range.contains(&row)),
        }
    }

    /// How many rows it holds.
    pub(super) fn len(&self) -> usize {
        self.lines.len()
    }

    pub(super) fn get(&mut self, row: StableRowIndex) -> Option<&LineEntry> {
        self.lines.get(&row)
    }

    pub(super) fn pop(&mut self, row: StableRowIndex) -> Option<LineEntry> {
        self.lines.pop(&row)
    }

    /// Holds `entry` for the row, if the row is one it keeps.
    pub(super) fn put(&mut self, row: StableRowIndex, entry: LineEntry) {
        if self.keeps(row) {
            self.lines.put(row, entry);
        }
    }

    /// Has every line fetched again before it counts as up to date.
    pub(super) fn make_all_stale(&mut self) {
        for (_, entry) in self.lines.iter_mut() {
            if let LineEntry::Line(line) = entry {
                let line = std::mem::replace(line, Line::with_width(0, 0));
                *entry = LineEntry::Stale(line);
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn line(text: &str) -> LineEntry {
        LineEntry::Line(Line::from_text(text, &Default::default(), 0, None))
    }

    #[test]
    fn making_every_line_stale_keeps_the_lines_and_the_capacity() {
        let mut cache = LineCache::recent(NonZeroUsize::new(3).unwrap());
        cache.put(0, line("zero"));
        cache.put(1, line("one"));
        cache.make_all_stale();
        match cache.get(1) {
            Some(LineEntry::Stale(line)) => assert_eq!(line.as_str(), "one"),
            entry => panic!("row 1 is {:?}", entry),
        }
        for row in 2..100 {
            cache.put(row, line("more"));
        }
        assert_eq!(cache.len(), 3);
        assert!(cache.get(96).is_none());
        assert!(cache.get(97).is_some());
    }

    #[test]
    fn only_the_rows_to_keep_are_held() {
        let mut cache = LineCache::of_rows();
        cache.put(0, line("before any row is kept"));
        assert_eq!(cache.len(), 0);

        cache.keep_rows([10..13, 2..4]);
        for row in 0..20 {
            cache.put(row, line("row"));
        }
        assert_eq!(cache.len(), 5);

        // The screen moves on a row: the row that left it goes.
        cache.keep_rows([11..14, 0..0]);
        assert_eq!(cache.len(), 2);
        assert!(cache.get(10).is_none());
        assert!(cache.get(11).is_some());
        cache.make_all_stale();
        cache.put(10, line("left"));
        assert_eq!(cache.len(), 2);
    }
}
