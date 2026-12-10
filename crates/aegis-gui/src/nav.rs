//! Back and forward through the places visited, like a web browser: switching sheets and long
//! jumps (Go To, links, the formula graph, Ctrl+arrows to the end of the data, find) are
//! remembered; moving a few cells with the arrow keys or the mouse only updates where you are.

use aegis_core::CellCoord;

/// Rows or columns a single move must cross to count as a jump.
pub const JUMP_ROWS: u64 = 40;
pub const JUMP_COLS: u32 = 15;
/// Places kept in each direction.
const MAX: usize = 100;

/// One place: the sheet, the selection and the scroll position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub sheet: String,
    pub anchor: CellCoord,
    pub corner: CellCoord,
    pub cursor: CellCoord,
    pub top: u64,
    pub left: u32,
}

impl Place {
    /// `Sheet!A1` of the active cell.
    pub fn label(&self) -> String {
        let s = if self.sheet.chars().all(|c| c.is_alphanumeric() || c == '_') { self.sheet.clone() } else { format!("'{}'", self.sheet) };
        format!("{s}!{}", self.cursor.to_a1())
    }

    fn far_from(&self, other: &Place) -> bool {
        self.sheet != other.sheet || self.cursor.row.abs_diff(other.cursor.row) >= JUMP_ROWS || self.cursor.col.abs_diff(other.cursor.col) >= JUMP_COLS
    }
}

#[derive(Clone, Debug, Default)]
pub struct Nav {
    back: Vec<Place>,
    forward: Vec<Place>,
    /// where the view was when last noted
    here: Option<Place>,
}

impl Nav {
    /// Records `now` as the current place; a different sheet or a long jump from the previous
    /// place pushes that one onto the back list and clears the forward list.
    pub fn note(&mut self, now: Place) {
        if let Some(prev) = self.here.take() {
            if now.far_from(&prev) {
                if self.back.last() != Some(&prev) {
                    self.back.push(prev);
                    if self.back.len() > MAX {
                        self.back.remove(0);
                    }
                }
                self.forward.clear();
            }
        }
        self.here = Some(now);
    }

    /// The place to go back to (skipping places whose sheet `exists` says is gone); `now`
    /// becomes the first forward place.
    pub fn back(&mut self, now: Place, exists: impl Fn(&str) -> bool) -> Option<Place> {
        Self::step(&mut self.back, &mut self.forward, &mut self.here, now, exists)
    }

    pub fn forward(&mut self, now: Place, exists: impl Fn(&str) -> bool) -> Option<Place> {
        Self::step(&mut self.forward, &mut self.back, &mut self.here, now, exists)
    }

    fn step(from: &mut Vec<Place>, to: &mut Vec<Place>, here: &mut Option<Place>, now: Place, exists: impl Fn(&str) -> bool) -> Option<Place> {
        while let Some(p) = from.pop() {
            if exists(&p.sheet) {
                to.push(now);
                *here = Some(p.clone());
                return Some(p);
            }
        }
        None
    }

    pub fn back_label(&self) -> Option<String> {
        self.back.last().map(Place::label)
    }

    pub fn forward_label(&self) -> Option<String> {
        self.forward.last().map(Place::label)
    }

    /// Keeps the places of a renamed sheet.
    pub fn rename(&mut self, old: &str, new: &str) {
        for p in self.back.iter_mut().chain(self.forward.iter_mut()).chain(self.here.iter_mut()) {
            if p.sheet == old {
                p.sheet = new.to_string();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(sheet: &str, a1: &str) -> Place {
        let c = CellCoord::from_a1(a1).unwrap();
        Place { sheet: sheet.into(), anchor: c, corner: c, cursor: c, top: c.row, left: 0 }
    }

    #[test]
    fn back_and_forward_like_a_browser() {
        let mut n = Nav::default();
        let all = |_: &str| true;
        n.note(p("S1", "A1"));
        n.note(p("S1", "B3")); // small moves are not places of their own
        assert!(n.back_label().is_none());
        n.note(p("S2", "C1")); // another sheet
        n.note(p("S2", "C200")); // a long jump
        assert_eq!(n.back_label().as_deref(), Some("S2!C1"));
        let b = n.back(p("S2", "C201"), all).unwrap();
        assert_eq!(b.label(), "S2!C1");
        assert_eq!(n.back(b.clone(), all).unwrap().label(), "S1!B3");
        assert_eq!(n.forward_label().as_deref(), Some("S2!C1"));
        assert!(n.back(p("S1", "B3"), all).is_none());
        // forward, then a new jump drops the rest of the forward list
        let f = n.forward(p("S1", "B3"), all).unwrap();
        assert_eq!(f.label(), "S2!C1");
        n.note(f);
        n.note(p("S3", "A1"));
        assert!(n.forward_label().is_none());
        assert_eq!(n.back_label().as_deref(), Some("S2!C1"));
    }

    #[test]
    fn gone_and_renamed_sheets() {
        let mut n = Nav::default();
        n.note(p("Old", "A1"));
        n.note(p("Gone", "A1"));
        n.note(p("Last", "A1"));
        n.rename("Old", "New");
        let b = n.back(p("Last", "A1"), |s| s != "Gone").unwrap();
        assert_eq!(b.sheet, "New");
        assert_eq!(p("My Data", "B2").label(), "'My Data'!B2");
    }
}
