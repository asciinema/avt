use alloc::{sync::Arc, vec, vec::Vec};

/// One pixel with red, green, blue and alpha channels.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// A decoded image: a row-major, tightly packed RGBA pixel buffer.
#[derive(Debug, PartialEq)]
pub(crate) struct Raster {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Rgba>,
}

/// A decoded image anchored to a terminal cell. The pixel data is shared
/// so several placements can refer to the same raster.
///
/// When the terminal knows its cell pixel size, a Sixel image tracks its cell
/// footprint (`cols` x `rows`) and which of those cells have been overwritten by
/// later cell content (the [`occluded`](Image::is_occluded) mask). A real
/// terminal paints sixel pixels once and lets subsequent text overwrite them;
/// the mask lets a renderer reproduce that by skipping occluded cells.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    /// Anchor cell column (top-left of the image), in view coordinates.
    pub col: usize,
    /// Anchor cell row, in view coordinates.
    pub row: usize,
    data: Arc<Raster>,
    cols: usize,
    rows: usize,
    occluded: Vec<bool>,
    kitty: Option<KittyPlacement>,
}

/// Renderer metadata for a Kitty Graphics placement.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct KittyPlacement {
    /// Image identifier. Zero means the image is anonymous.
    pub image_id: u32,
    /// Optional client-supplied placement identifier, or zero.
    pub placement_id: u32,
    /// Source rectangle as (x, y, width, height), in image pixels.
    pub source: (usize, usize, usize, usize),
    /// (X, Y) pixel offsets within the anchor cell.
    pub offset: (usize, usize),
    /// Requested display size in (columns, rows). Zero means automatic.
    pub cell_extent: (usize, usize),
    /// Stacking order. Negative values place the image under text.
    pub z_index: i32,
}

impl Image {
    pub(crate) fn from_kitty(
        (col, row): (usize, usize),
        data: Arc<Raster>,
        (cols, rows): (usize, usize),
        kitty: KittyPlacement,
    ) -> Self {
        Self {
            col,
            row,
            data,
            cols,
            rows,
            kitty: Some(kitty),
            occluded: Vec::new(),
        }
    }

    /// Layout metadata for Kitty Graphics images.
    pub fn kitty(&self) -> Option<&KittyPlacement> {
        self.kitty.as_ref()
    }

    pub(crate) fn insert_in_paint_order(self, images: &mut Vec<Self>) {
        let key = self.paint_key();
        let index = images.partition_point(|image| image.paint_key() <= key);
        images.insert(index, self);
    }

    fn paint_key(&self) -> (i32, u32) {
        self.kitty().map_or((0, 0), |p| (p.z_index, p.image_id))
    }

    pub(crate) fn pixel_count(&self) -> usize {
        self.data.pixels.len()
    }

    /// Create an image anchored at cell (`col`, `row`) from a row-major RGBA
    /// buffer of `width * height` pixels. The cell footprint is unknown, so no
    /// occlusion is tracked.
    pub fn new(col: usize, row: usize, width: usize, height: usize, pixels: Vec<Rgba>) -> Self {
        Image {
            col,
            row,
            data: Arc::new(Raster {
                width,
                height,
                pixels,
            }),
            cols: 0,
            rows: 0,
            occluded: Vec::new(),
            kitty: None,
        }
    }

    pub(crate) fn from_sixel(
        col: usize,
        row: usize,
        sixel: Raster,
        cell_size: Option<(usize, usize)>,
    ) -> Self {
        let (cols, rows) = match cell_size {
            Some((cw, ch)) if cw > 0 && ch > 0 => {
                (sixel.width.div_ceil(cw), sixel.height.div_ceil(ch))
            }
            _ => (0, 0),
        };

        Image {
            col,
            row,
            data: Arc::new(sixel),
            cols,
            rows,
            occluded: vec![false; cols * rows],
            kitty: None,
        }
    }

    /// Image width in pixels.
    pub fn width(&self) -> usize {
        self.data.width
    }

    /// Image height in pixels.
    pub fn height(&self) -> usize {
        self.data.height
    }

    /// The complete row-major RGBA raster (`width * height` pixels).
    pub fn pixels(&self) -> &[Rgba] {
        &self.data.pixels
    }

    /// The image's cell footprint width, or `0` if the cell size is unknown.
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// The image's cell footprint height, or `0` if the cell size is unknown.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Whether the footprint cell at offset (`dcol`, `drow`) from the anchor has
    /// been overwritten by later cell content (and so should hide the image
    /// there). Kitty placements and images with unknown cell size always return `false`.
    pub fn is_occluded(&self, dcol: usize, drow: usize) -> bool {
        !self.occluded.is_empty()
            && dcol < self.cols
            && drow < self.rows
            && self.occluded[drow * self.cols + dcol]
    }

    /// Mark the footprint cell containing view position (`col`, `row`) occluded,
    /// because cell content was drawn there after the image was placed.
    pub(crate) fn occlude(&mut self, row: usize, cols: core::ops::Range<usize>) {
        if self.occluded.is_empty() {
            return;
        }
        let Some(row) = row.checked_sub(self.row).filter(|&row| row < self.rows) else {
            return;
        };
        let start = cols.start.saturating_sub(self.col).min(self.cols);
        let end = cols.end.saturating_sub(self.col).min(self.cols);
        let offset = row * self.cols;
        self.occluded[offset + start..offset + end].fill(true);
    }
}
