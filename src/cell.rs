use crate::pen::Pen;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::str;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Bytes reserved inline; longer graphemes use shared storage.
pub(crate) const MAX_CLUSTER_BYTES: usize = 32;

/// The number of terminal columns occupied by a single grapheme cluster.
pub(crate) fn display_width(cluster: &str) -> usize {
    cluster.width().clamp(1, 2)
}

pub(crate) fn clusters_form_one_grapheme(left: &str, right: &str) -> bool {
    let mut combined = String::with_capacity(left.len() + right.len());
    combined.push_str(left);
    combined.push_str(right);
    let mut graphemes = combined.graphemes(true);
    graphemes.next().is_some() && graphemes.next().is_none()
}

#[derive(Clone, PartialEq, Eq)]
enum Cluster {
    Inline {
        bytes: [u8; MAX_CLUSTER_BYTES],
        len: u8,
    },
    Heap(Arc<str>),
}

impl Cluster {
    const fn space() -> Self {
        let mut bytes = [0u8; MAX_CLUSTER_BYTES];
        bytes[0] = b' ';
        Self::Inline { bytes, len: 1 }
    }

    fn from_str(s: &str) -> Self {
        if s.is_empty() {
            return Self::space();
        }
        if s.len() > MAX_CLUSTER_BYTES {
            return Self::Heap(Arc::from(s));
        }
        let mut bytes = [0u8; MAX_CLUSTER_BYTES];
        bytes[..s.len()].copy_from_slice(s.as_bytes());
        Self::Inline {
            bytes,
            len: s.len() as u8,
        }
    }

    fn as_str(&self) -> &str {
        match self {
            // SAFETY: space() and from_str() store only complete valid UTF-8.
            Self::Inline { bytes, len } => unsafe {
                str::from_utf8_unchecked(&bytes[..*len as usize])
            },
            Self::Heap(s) => s,
        }
    }
}

impl fmt::Debug for Cluster {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}

/// A terminal column containing text or the trailing half of a wide cluster.
/// A cell may contain additional zero-width scalars after a grapheme boundary.
/// Cells are owned and cloneable, but do not implement `Copy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell(Cluster, Occupancy, Pen);

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum Occupancy {
    Single,
    WideHead,
    WideTail,
}

impl Occupancy {
    pub(crate) fn width(&self) -> u8 {
        match self {
            Occupancy::Single => 1,
            Occupancy::WideHead => 2,
            Occupancy::WideTail => 0,
        }
    }
}

impl Cell {
    /// Clones a row's cells, copying inline-only rows in bulk.
    pub(crate) fn clone_slice(cells: &[Cell]) -> Vec<Cell> {
        // Keep this exhaustive so adding an owned field forces a review of
        // the bulk-copy safety argument below.
        fn is_inline(Cell(cluster, occupancy, pen): &Cell) -> bool {
            fn assert_copy<T: Copy>(_: &T) {}
            assert_copy(occupancy);
            assert_copy(pen);
            match cluster {
                Cluster::Inline { bytes, len } => {
                    assert_copy(bytes);
                    assert_copy(len);
                    true
                }
                Cluster::Heap(_) => false,
            }
        }

        if cells.iter().all(is_inline) {
            let mut result = Vec::with_capacity(cells.len());
            // SAFETY: Inline clusters, Occupancy, and Pen contain no owned
            // resources. Duplicating them cannot duplicate ownership; the
            // destination is allocated separately and has sufficient capacity.
            // If Cell gains another owned field, this fast path must be revised.
            unsafe {
                core::ptr::copy_nonoverlapping(cells.as_ptr(), result.as_mut_ptr(), cells.len());
                result.set_len(cells.len());
            }
            result
        } else {
            cells.to_vec()
        }
    }
    pub(crate) fn new(contents: &str, occupancy: Occupancy, pen: Pen) -> Self {
        Cell(Cluster::from_str(contents), occupancy, pen)
    }

    pub(crate) fn blank(pen: Pen) -> Self {
        Cell(Cluster::space(), Occupancy::Single, pen)
    }

    pub(crate) fn is_default(&self) -> bool {
        self.0.as_str() == " " && self.1 == Occupancy::Single && self.2.is_default()
    }

    /// Returns the complete text stored in this cell, including zero-width
    /// scalars attached across a grapheme boundary.
    /// Renderers should skip trailing cells, identified by [`Cell::width`] == 0.
    pub fn contents(&self) -> &str {
        self.0.as_str()
    }

    /// Returns the first scalar value of the cell's grapheme cluster.
    ///
    /// Prefer [`Cell::contents`] when rendering text, as a cell can contain
    /// multiple Unicode scalar values.
    pub fn char(&self) -> char {
        self.0.as_str().chars().next().unwrap_or(' ')
    }

    pub(crate) fn occupancy(&self) -> Occupancy {
        self.1
    }

    /// Returns 1 or 2 for a cluster, or 0 for the trailing column of a wide cluster.
    pub fn width(&self) -> u8 {
        self.1.width()
    }

    /// The cell's style. Both cells of a wide character share the same pen,
    /// including the zero-width tail.
    pub fn pen(&self) -> &Pen {
        &self.2
    }

    pub(crate) fn set(&mut self, contents: &str, occupancy: Occupancy, pen: Pen) {
        self.0 = Cluster::from_str(contents);
        self.1 = occupancy;
        self.2 = pen;
    }

    #[inline]
    pub(crate) fn set_ascii(&mut self, byte: u8, pen: Pen) {
        debug_assert!((b' '..=b'~').contains(&byte));
        if let Cluster::Inline { bytes, len } = &mut self.0 {
            // Keep the unused bytes zeroed, as in Cluster::from_str: equality
            // compares the complete inline representation.
            bytes[1..usize::from(*len)].fill(0);
            bytes[0] = byte;
            *len = 1;
        } else {
            let mut bytes = [0; MAX_CLUSTER_BYTES];
            bytes[0] = byte;
            self.0 = Cluster::Inline { bytes, len: 1 };
        }
        self.1 = Occupancy::Single;
        self.2 = pen;
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self::blank(Pen::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_cluster_is_preserved() {
        let cluster = "a\u{301}".repeat(100);
        let cell = Cell::new(&cluster, Occupancy::Single, Pen::default());
        assert_eq!(cell.contents(), cluster);
    }

    #[test]
    fn cloning_inline_and_mixed_cells_preserves_text_and_ownership() {
        let cluster = alloc::format!("a{}", "\u{301}".repeat(100));
        let pen = Pen::default();
        let inline = [Cell::new("a", Occupancy::Single, pen), Cell::blank(pen)];
        let inline_copy = Cell::clone_slice(&inline);
        assert_eq!(inline_copy, inline);

        let mixed = [
            inline[0].clone(),
            Cell::new(&cluster, Occupancy::Single, pen),
        ];
        let copy = Cell::clone_slice(&mixed);
        if let (Cluster::Heap(left), Cluster::Heap(right)) = (&mixed[1].0, &copy[1].0) {
            assert!(Arc::ptr_eq(left, right));
        } else {
            panic!("long cluster must use shared storage");
        }
        drop(mixed);
        assert_eq!(copy[1].contents(), cluster);
    }

    #[test]
    fn ascii_replacement_clears_inline_bytes_and_releases_shared_text() {
        let pen = Pen::default();
        let mut cell = Cell::new("e\u{301}", Occupancy::Single, pen);
        cell.set_ascii(b'X', pen);
        assert_eq!(cell, Cell::new("X", Occupancy::Single, pen));

        let long = alloc::format!("a{}", "\u{301}".repeat(100));
        let mut cell = Cell::new(&long, Occupancy::Single, pen);
        let snapshot = cell.clone();
        cell.set_ascii(b' ', pen);
        assert_eq!(cell, Cell::blank(pen));
        assert_eq!(snapshot.contents(), long);
    }

    #[test]
    fn clone_slice_handles_empty_and_boundary_sized_clusters() {
        assert!(Cell::clone_slice(&[]).is_empty());
        let pen = Pen::default();
        let inline = alloc::format!("a{}", "\u{301}".repeat(15));
        let heap = alloc::format!("a{}", "\u{301}".repeat(16));
        assert_eq!(inline.len(), 31);
        assert_eq!(heap.len(), 33);
        let cells = [
            Cell::new(&inline, Occupancy::Single, pen),
            Cell::new(&heap, Occupancy::Single, pen),
        ];
        let copy = Cell::clone_slice(&cells);
        drop(cells);
        assert_eq!(copy[0].contents(), inline);
        assert_eq!(copy[1].contents(), heap);
    }

    #[test]
    fn family_zwj_emoji_fits_inline() {
        let cluster = "👨‍👩‍👧‍👦";
        assert!(cluster.len() <= MAX_CLUSTER_BYTES);
        let cell = Cell::new(cluster, Occupancy::WideHead, Pen::default());
        assert_eq!(cell.contents(), cluster);
    }
}
