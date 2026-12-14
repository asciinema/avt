//! Kitty Graphics commands for in-band terminal recordings.

use alloc::{sync::Arc, vec::Vec};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use zune_core::{colorspace::ColorSpace, options::DecoderOptions, result::DecodingResult};

use crate::{Image, KittyPlacement, Rgba, graphics::Raster};

pub(crate) const MAX_APC_BYTES: usize = 8192;
const MAX_TRANSFER_BYTES: usize = 32 * 1024 * 1024;
const MAX_PIXELS: usize = 8 * 1024 * 1024;
const MAX_STORED_PIXELS: usize = 32 * 1024 * 1024;
const MAX_IMAGES: usize = 1024;
const MAX_DIMENSION: usize = 8192;

#[derive(Debug)]
struct Command {
    action: u8,
    medium: u8,
    format: u32,
    compressed: bool,
    uncompressed_size: usize,
    quiet: Option<u32>,
    more: bool,
    width: usize,
    height: usize,
    id: u32,
    number: u32,
    placement: u32,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    offset: (usize, usize),
    cells: (usize, usize),
    z: i32,
    stationary: bool,
    delete: u8,
    unsupported_layout: bool,
    feature_query: bool,
}

impl Default for Command {
    fn default() -> Self {
        Self {
            action: b't',
            medium: b'd',
            format: 32,
            compressed: false,
            more: false,
            uncompressed_size: 0,
            quiet: None,
            width: 0,
            height: 0,
            id: 0,
            number: 0,
            placement: 0,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            offset: (0, 0),
            cells: (0, 0),
            z: 0,
            stationary: false,
            delete: b'a',
            unsupported_layout: false,
            feature_query: false,
        }
    }
}

impl Command {
    fn parse(header: &str) -> Option<Self> {
        fn byte(value: &str) -> Option<u8> {
            let [byte] = value.as_bytes() else {
                return None;
            };
            Some(*byte)
        }

        let mut command = Self::default();
        for field in header.split(',').filter(|field| !field.is_empty()) {
            let (key, value) = field.split_once('=')?;
            let number = || value.parse::<u32>().ok();
            let size = || number().map(|value| value as usize);
            match key {
                "a" => command.action = byte(value)?,
                "t" => command.medium = byte(value)?,
                "f" => command.format = number()?,
                "o" if value == "z" => command.compressed = true,
                "o" => return None,
                "m" if value == "0" || value == "1" => command.more = value == "1",
                "m" => return None,
                "e" => command.feature_query = true,
                "S" => command.uncompressed_size = size()?,
                "q" => command.quiet = Some(number()?),
                "s" => command.width = size()?,
                "v" => command.height = size()?,
                "i" => command.id = number()?,
                "I" => command.number = number()?,
                "p" => command.placement = number()?,
                "x" => command.x = size()?,
                "y" => command.y = size()?,
                "w" => command.w = size()?,
                "h" => command.h = size()?,
                "X" => command.offset.0 = size()?,
                "Y" => command.offset.1 = size()?,
                "c" => command.cells.0 = size()?,
                "r" => command.cells.1 = size()?,
                "z" => command.z = value.parse().ok()?,
                "C" => command.stationary = number()? == 1,
                "d" => command.delete = byte(value)?,
                "U" | "P" | "Q" => command.unsupported_layout |= number()? != 0,
                "H" | "V" => command.unsupported_layout |= value.parse::<i32>().ok()? != 0,
                _ => {}
            }
        }
        Some(command)
    }

    fn reply(&self, id: u32, status: &str, mut change: Change) -> Change {
        let quiet = self.quiet.unwrap_or(0);
        if (id == 0 && self.number == 0) || quiet >= 2 || (quiet == 1 && status == "OK") {
            return change;
        }

        use core::fmt::Write as _;
        let mut response = alloc::format!("\x1b_Gi={id}");
        if self.number != 0 {
            let _ = write!(response, ",I={}", self.number);
        }
        if self.placement != 0 {
            let _ = write!(response, ",p={}", self.placement);
        }
        let _ = write!(response, ";{status}\x1b\\");
        change.response = Some(response);
        change
    }

    fn raster(&self, mut bytes: Vec<u8>) -> Option<Raster> {
        if self.format == 100 {
            if self.compressed {
                let size = self.uncompressed_size;
                if !(1..=MAX_TRANSFER_BYTES).contains(&size) {
                    return None;
                }
                bytes =
                    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bytes, size).ok()?;
                if bytes.len() != size {
                    return None;
                }
            }
            return png(&bytes);
        }

        let channels = match self.format {
            24 => 3,
            32 => 4,
            _ => return None,
        };
        let count = bounded_area(self.width, self.height)?;
        let len = count * channels;
        if self.compressed {
            bytes = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bytes, len).ok()?;
        }
        if bytes.len() != len {
            return None;
        }
        let pixels = bytes
            .chunks_exact(channels)
            .map(|p| Rgba::new(p[0], p[1], p[2], p.get(3).copied().unwrap_or(255)))
            .collect();

        Some(Raster {
            width: self.width,
            height: self.height,
            pixels,
        })
    }

    fn image(
        &self,
        anchor: (usize, usize),
        cell_size: Option<(usize, usize)>,
        id: u32,
        raster: Arc<Raster>,
    ) -> Option<Image> {
        let available_width = raster.width.checked_sub(self.x)?;
        let available_height = raster.height.checked_sub(self.y)?;
        let width = if self.w == 0 {
            available_width
        } else {
            self.w.min(available_width)
        };
        let height = if self.h == 0 {
            available_height
        } else {
            self.h.min(available_height)
        };
        if width == 0 || height == 0 || self.unsupported_layout {
            return None;
        }

        let (cols, rows) = self.cells;
        let footprint = if let Some((cw, ch)) = cell_size {
            if self.offset.0 >= cw || self.offset.1 >= ch {
                return None;
            }
            // Use a wider type for layout arithmetic with caller-supplied cell sizes.
            let (cw, ch) = (cw as u128, ch as u128);
            let (width, height) = (width as u128, height as u128);
            let cols = match (cols, rows) {
                (0, 0) => (width + self.offset.0 as u128).div_ceil(cw),
                (0, rows) => (rows as u128 * ch * width).div_ceil(height * cw),
                (cols, _) => cols as u128,
            };
            let rows = match self.cells {
                (0, 0) => (height + self.offset.1 as u128).div_ceil(ch),
                (cols, 0) => (cols as u128 * cw * height).div_ceil(width * ch),
                (_, rows) => rows as u128,
            };
            (
                usize::try_from(cols).unwrap_or(usize::MAX),
                usize::try_from(rows).unwrap_or(usize::MAX),
            )
        } else {
            (cols, rows)
        };

        let placement = KittyPlacement {
            image_id: id,
            placement_id: if id == 0 { 0 } else { self.placement },
            source: (self.x, self.y, width, height),
            offset: self.offset,
            cell_extent: self.cells,
            z_index: self.z,
        };
        Some(Image::from_kitty(anchor, raster, footprint, placement))
    }
}

fn bounded_area(width: usize, height: usize) -> Option<usize> {
    if !(1..=MAX_DIMENSION).contains(&width) || !(1..=MAX_DIMENSION).contains(&height) {
        return None;
    }
    width
        .checked_mul(height)
        .filter(|&count| count <= MAX_PIXELS)
}

fn png(bytes: &[u8]) -> Option<Raster> {
    // Check IHDR before giving the decoder the stream. Header processing can
    // collect IDAT chunks, and decoding allocates buffers based on dimensions.
    if bytes.get(..16)? != b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?) as usize;
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?) as usize;
    let count = bounded_area(width, height)?;
    let options = DecoderOptions::new_safe()
        .set_max_width(width)
        .set_max_height(height);
    let chunks = pixel_chunks(bytes)?;
    let mut decoder = zune_png::PngDecoder::new_with_options(chunks.as_slice(), options);
    let decoded = decoder.decode().ok()?;
    if decoder.get_dimensions()? != (width, height) {
        return None;
    }
    let color = decoder.get_colorspace()?;
    let pixels = match decoded {
        DecodingResult::U8(data) => png_pixels(&data, color, count, |value| value)?,
        DecodingResult::U16(data) => png_pixels(&data, color, count, |value| (value >> 8) as u8)?,
        _ => return None,
    };
    Some(Raster {
        width,
        height,
        pixels,
    })
}

// Preserve the chunks needed to decode static pixels. Metadata such as iCCP
// and zTXt can contain separate compressed streams without image-size limits.
fn pixel_chunks(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut result = bytes.get(..33)?.to_vec();
    let mut remaining = bytes.get(33..)?;
    let mut has_data = false;
    while !remaining.is_empty() {
        let size = u32::from_be_bytes(remaining.get(..4)?.try_into().ok()?) as usize;
        let end = size.checked_add(12)?;
        let chunk = remaining.get(..end)?;
        match chunk.get(4..8)? {
            b"IDAT" => {
                has_data = true;
                result.extend_from_slice(chunk);
            }
            b"PLTE" if !has_data && (3..=768).contains(&size) && size % 3 == 0 => {
                result.extend_from_slice(chunk);
            }
            b"tRNS" if !has_data && (1..=256).contains(&size) => {
                result.extend_from_slice(chunk);
            }
            b"IEND" if has_data && size == 0 => {
                result.extend_from_slice(chunk);
                return Some(result);
            }
            name if name[0].is_ascii_lowercase() && !matches!(name, b"tRNS") => {}
            _ => return None,
        }
        remaining = &remaining[end..];
    }
    None
}

fn png_pixels<T: Copy>(
    data: &[T],
    color: ColorSpace,
    count: usize,
    byte: impl Fn(T) -> u8,
) -> Option<Vec<Rgba>> {
    let channels = match color {
        ColorSpace::RGB => 3,
        ColorSpace::RGBA => 4,
        ColorSpace::Luma => 1,
        ColorSpace::LumaA => 2,
        _ => return None,
    };
    if data.len() != count * channels {
        return None;
    }
    Some(
        data.chunks_exact(channels)
            .map(|pixel| {
                let red = byte(pixel[0]);
                if channels <= 2 {
                    Rgba::new(
                        red,
                        red,
                        red,
                        pixel.get(1).copied().map(&byte).unwrap_or(255),
                    )
                } else {
                    Rgba::new(
                        red,
                        byte(pixel[1]),
                        byte(pixel[2]),
                        pixel.get(3).copied().map(&byte).unwrap_or(255),
                    )
                }
            })
            .collect(),
    )
}

#[derive(Debug)]
struct Upload {
    command: Command,
    bytes: Vec<u8>,
}

#[derive(Debug)]
struct StoredImage {
    id: u32,
    number: u32,
    raster: Arc<Raster>,
}

#[derive(Debug, Default)]
pub(crate) struct State {
    upload: Option<Upload>,
    stored: Vec<StoredImage>,
    next_id: u32,
}

#[derive(Default)]
pub(crate) struct Change {
    pub changed: bool,
    pub advance: Option<(usize, usize)>,
    pub response: Option<alloc::string::String>,
}

impl State {
    pub(crate) fn execute(
        &mut self,
        data: &str,
        images: &mut Vec<Image>,
        anchor: (usize, usize),
        cell_size: Option<(usize, usize)>,
    ) -> Change {
        let Some((header, payload)) =
            (data.len() < MAX_APC_BYTES).then(|| data.split_once(';').unwrap_or((data, "")))
        else {
            self.upload = None;
            return Change::default();
        };
        let Some(command) = Command::parse(header) else {
            self.upload = None;
            return Change::default();
        };

        if command.id != 0 && command.number != 0 {
            self.upload = None;
            return command.reply(
                command.id,
                "EINVAL:both image ID and number supplied",
                Change::default(),
            );
        }
        if command.action == b'q' && command.feature_query {
            return command.reply(
                command.id,
                "ENOTSUP:unsupported graphics feature",
                Change::default(),
            );
        }

        if command.action == b'd' {
            self.upload = None;
            return Change {
                changed: self.delete(&command, images, anchor),
                ..Change::default()
            };
        }

        if command.action == b'p' {
            let Some(stored) = self.find(command.id, command.number) else {
                return command.reply(command.id, "ENOENT:image not found", Change::default());
            };
            let change = place(
                &command,
                images,
                anchor,
                cell_size,
                stored.id,
                stored.raster.clone(),
            );
            let status = if change.changed {
                "OK"
            } else {
                "EINVAL:invalid placement"
            };
            return command.reply(stored.id, status, change);
        }

        if !matches!(command.action, b't' | b'T' | b'q') || command.medium != b'd' {
            self.upload = None;
            return command.reply(
                command.id,
                "ENOTSUP:unsupported graphics command",
                Change::default(),
            );
        }

        let continued = header
            .split(',')
            .all(|field| field.is_empty() || field.starts_with("m=") || field.starts_with("q="));
        let upload = self.upload.take().filter(|_| continued);
        let more = command.more;
        let quiet = command.quiet;
        let mut upload = upload.unwrap_or_else(|| Upload {
            command,
            bytes: Vec::new(),
        });
        upload.command.quiet = quiet.or(upload.command.quiet);
        let Ok(chunk) = STANDARD.decode(payload) else {
            return upload.command.reply(
                upload.command.id,
                "EINVAL:invalid Base64",
                Change::default(),
            );
        };
        if upload.bytes.len() + chunk.len() > MAX_TRANSFER_BYTES {
            return upload.command.reply(
                upload.command.id,
                "ENOSPC:upload too large",
                Change::default(),
            );
        }
        upload.bytes.extend(chunk);
        if more {
            self.upload = Some(upload);
            return Change::default();
        }

        let command = upload.command;
        let Some(raster) = command.raster(upload.bytes) else {
            return command.reply(
                command.id,
                "EINVAL:invalid or unsupported image",
                Change::default(),
            );
        };
        if command.action == b'q' {
            return command.reply(command.id, "OK", Change::default());
        }
        let raster = Arc::new(raster);
        let id = self.store(&command, raster.clone(), images);
        let Some(id) = id else {
            return command.reply(command.id, "ENOSPC:image quota exceeded", Change::default());
        };
        let before = images.len();
        if id != 0 {
            images.retain(|image| !image.kitty().is_some_and(|p| p.image_id == id));
        }
        let removed = images.len() != before;
        let mut change = Change::default();
        let mut status = "OK";
        if command.action == b'T' {
            change = place(&command, images, anchor, cell_size, id, raster);
            if !change.changed {
                status = "EINVAL:invalid placement";
            }
        }
        change.changed |= removed;
        command.reply(id, status, change)
    }

    fn find(&self, id: u32, number: u32) -> Option<&StoredImage> {
        self.stored.iter().rev().find(|image| {
            (id != 0 && image.id == id) || (id == 0 && number != 0 && image.number == number)
        })
    }

    fn store(&mut self, command: &Command, raster: Arc<Raster>, images: &[Image]) -> Option<u32> {
        let stored_pixels: usize = self
            .stored
            .iter()
            .filter(|image| image.id != command.id)
            .map(|image| image.raster.pixels.len())
            .sum();
        let anonymous_pixels: usize = images
            .iter()
            .filter(|image| {
                image
                    .kitty()
                    .is_some_and(|placement| placement.image_id == 0)
            })
            .map(Image::pixel_count)
            .sum();
        if stored_pixels + anonymous_pixels + raster.pixels.len() > MAX_STORED_PIXELS {
            return None;
        }
        if command.id == 0 && command.number == 0 {
            return Some(0);
        }

        let id = if command.id != 0 {
            command.id
        } else {
            loop {
                self.next_id = self.next_id.wrapping_add(1).max(1);
                if self.find(self.next_id, 0).is_none() {
                    break self.next_id;
                }
            }
        };
        if self.stored.len() >= MAX_IMAGES && self.find(id, 0).is_none() {
            return None;
        }
        self.stored.retain(|image| image.id != id);
        self.stored.push(StoredImage {
            id,
            number: command.number,
            raster,
        });
        Some(id)
    }

    fn delete(
        &mut self,
        command: &Command,
        images: &mut Vec<Image>,
        anchor: (usize, usize),
    ) -> bool {
        let selector = command.delete.to_ascii_lowercase();
        let id = match selector {
            b'i' => command.id,
            b'n' => self.find(0, command.number).map_or(0, |image| image.id),
            _ => 0,
        };
        let mut removed = Vec::new();
        images.retain(|image| {
            let Some(p) = image.kitty() else { return true };
            let contains_col = |col: usize| {
                col.checked_sub(image.col)
                    .is_some_and(|delta| delta < image.cols().max(1))
            };
            let contains_row = |row: usize| {
                row.checked_sub(image.row)
                    .is_some_and(|delta| delta < image.rows().max(1))
            };
            let x = command.x.checked_sub(1).is_some_and(contains_col);
            let y = command.y.checked_sub(1).is_some_and(contains_row);
            let matches = match selector {
                b'a' => true,
                b'i' | b'n' => {
                    id != 0
                        && p.image_id == id
                        && (command.placement == 0 || command.placement == p.placement_id)
                }
                b'c' => contains_col(anchor.0) && contains_row(anchor.1),
                b'p' => x && y,
                b'q' => x && y && p.z_index == command.z,
                b'r' => p.image_id != 0 && (command.x..=command.y).contains(&(p.image_id as usize)),
                b'x' => x,
                b'y' => y,
                b'z' => p.z_index == command.z,
                _ => false,
            };
            if matches {
                removed.push(p.image_id);
            }
            !matches
        });

        if command.delete.is_ascii_uppercase() {
            self.stored.retain(|stored| {
                let key_matches = match selector {
                    b'a' => true,
                    b'i' | b'n' => stored.id == id && command.placement == 0,
                    b'r' => (command.x..=command.y).contains(&(stored.id as usize)),
                    _ => false,
                };
                !(key_matches || removed.contains(&stored.id))
                    || images
                        .iter()
                        .any(|image| image.kitty().is_some_and(|p| p.image_id == stored.id))
            });
        }
        !removed.is_empty()
    }
}

fn place(
    command: &Command,
    images: &mut Vec<Image>,
    anchor: (usize, usize),
    cell_size: Option<(usize, usize)>,
    id: u32,
    raster: Arc<Raster>,
) -> Change {
    let Some(image) = command.image(anchor, cell_size, id, raster) else {
        return Change::default();
    };
    let placement_id = image.kitty().unwrap().placement_id;
    if placement_id != 0 {
        images.retain(|image| {
            !image
                .kitty()
                .is_some_and(|p| p.image_id == id && p.placement_id == placement_id)
        });
    }
    if images
        .iter()
        .filter(|image| image.kitty().is_some())
        .count()
        >= MAX_IMAGES
    {
        return Change::default();
    }
    let advance = (!command.stationary).then(|| (image.cols(), image.rows()));
    image.insert_in_paint_order(images);
    Change {
        changed: true,
        advance,
        response: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Terminal,
        observer::{DirtyRows, Observation, Observer},
    };
    use alloc::{format, string::String};

    const TRANSMIT: &str = "\x1b_Ga=t,f=32,s=2,v=1,i=7;/wAAgAD/AAA=\x1b\\";

    #[test]
    fn upload_and_place_a_shared_crop_with_transparency() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.set_cell_size(4, 8);
        terminal.feed(TRANSMIT);
        assert!(terminal.images().is_empty());

        terminal.feed([
            "\x1b[2;3H",
            "\x1b_Ga=p,i=7,p=2,x=1,w=10,X=2,Y=3,c=2,r=1,z=3,C=1\x1b\\",
            "\x1b_Ga=p,i=7,p=3,z=-1,C=1\x1b\\",
        ]);
        let [under, over] = terminal.images() else {
            panic!("expected two placements")
        };
        assert_eq!(under.kitty().unwrap().z_index, -1);
        assert_eq!((over.col, over.row, over.cols(), over.rows()), (2, 1, 2, 1));
        let layout = over.kitty().unwrap();
        assert_eq!(layout.source, (1, 0, 1, 1));
        assert_eq!(layout.offset, (2, 3));
        assert_eq!(layout.cell_extent, (2, 1));
        assert_eq!(
            over.pixels(),
            [Rgba::new(255, 0, 0, 128), Rgba::new(0, 255, 0, 0)]
        );
        assert!(core::ptr::eq(over.pixels(), under.pixels()));
        assert_eq!(terminal.cursor().position(), Some((2, 1)));

        terminal.feed("X");
        assert!(!terminal.images()[1].is_occluded(0, 0));
    }

    #[test]
    fn chunk_and_escape_boundaries_do_not_leak_text() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed(["\x1b_", "Ga=T,f=24,s=2,v=1,C=1,m=1;/wAA\x1b", "\\"]);
        assert!(terminal.images().is_empty());

        terminal.feed(["\u{9f}Gm=0;AP8A", "\u{9c}X"]);
        assert_eq!(
            terminal.images()[0].pixels(),
            [Rgba::new(255, 0, 0, 255), Rgba::new(0, 255, 0, 255)]
        );
        assert_eq!(terminal.screen().row(0).unwrap().text().trim_end(), "X");
    }

    #[test]
    fn pending_apc_survives_dump_until_the_string_terminator() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed("\x1b_Ga=T,f=24,s=1,v=1,C=1;/wAA\x1b");
        assert!(terminal.images().is_empty());
        let mut restored = Terminal::new(8, 4).unwrap();
        restored.feed(terminal.dump().as_str());

        terminal.feed('\\');
        restored.feed('\\');
        assert_eq!(terminal.images().len(), 1);
        assert_eq!(terminal.images(), restored.images());
    }

    #[test]
    fn deleting_placements_can_keep_or_free_the_raster() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        let mut dirty = DirtyRows::new();
        terminal.feed_with(TRANSMIT, &mut dirty);
        terminal.feed("\x1b_Ga=p,i=7,p=2,C=1\x1b\\");
        terminal.feed(["\x1b[2;3H", "\x1b_Ga=p,i=7,p=2,C=1\x1b\\"]);
        assert_eq!(terminal.images().len(), 1);
        assert_eq!((terminal.images()[0].col, terminal.images()[0].row), (2, 1));

        let changed = terminal.feed_with("\x1b_Ga=d,d=i,i=7,p=2\x1b\\", &mut dirty);
        assert_eq!(changed, [0, 1, 2, 3]);
        assert!(terminal.images().is_empty());
        terminal.feed("\x1b_Ga=p,i=7,C=1\x1b\\");
        assert_eq!(terminal.images().len(), 1);

        terminal.feed(["\x1b_Ga=d,d=I,i=7\x1b\\", "\x1b_Ga=p,i=7,C=1\x1b\\"]);
        assert!(terminal.images().is_empty());
    }

    #[test]
    fn chunked_stored_raster_survives_until_its_last_placement_is_freed() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        let mut dirty = DirtyRows::new();
        terminal.feed_with("", &mut dirty);

        assert!(
            terminal
                .feed_with(
                    [
                        "\x1b_Ga=t,f=32,s=2,v=1,i=7,m=1;/wAA\x1b\\",
                        "\x1b_Gm=0;gAD/AAA=\x1b\\",
                    ],
                    &mut dirty
                )
                .is_empty()
        );
        assert!(terminal.images().is_empty());

        terminal.feed([
            "\x1b_Ga=p,i=7,p=1,z=-1,C=1\x1b\\",
            "\x1b_Ga=p,i=7,p=2,z=1,C=1\x1b\\",
        ]);
        assert_eq!(terminal.images().len(), 2);

        terminal.feed("\x1b_Ga=d,d=I,i=7,p=2\x1b\\");
        assert_eq!(terminal.images().len(), 1);
        assert_eq!(terminal.images()[0].kitty().unwrap().placement_id, 1);

        terminal.feed(["\x1b[2;3H", "\x1b_Ga=p,i=7,p=1,C=1\x1b\\"]);
        let [image] = terminal.images() else {
            panic!("expected the remaining placement at its new anchor");
        };
        assert_eq!((image.col, image.row), (2, 1));
        assert_eq!(
            image.pixels(),
            [Rgba::new(255, 0, 0, 128), Rgba::new(0, 255, 0, 0)]
        );

        terminal.feed(["\x1b_Ga=d,d=I,i=7,p=1\x1b\\", "\x1b_Ga=p,i=7,C=1\x1b\\"]);
        assert!(terminal.images().is_empty());
    }

    #[test]
    fn image_numbers_target_the_newest_upload() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed([
            "\x1b_Gf=24,s=1,v=1,I=12;/wAA\x1b\\",
            "\x1b_Gf=24,s=1,v=1,I=12;AAD/\x1b\\",
            "\x1b_Ga=p,I=12,C=1\x1b\\",
        ]);
        assert_eq!(terminal.images()[0].pixels(), [Rgba::new(0, 0, 255, 255)]);

        terminal.feed(["\x1b_Ga=d,d=N,I=12\x1b\\", "\x1b_Ga=p,I=12,C=1\x1b\\"]);
        assert_eq!(terminal.images().len(), 1);
        assert_eq!(terminal.images()[0].pixels(), [Rgba::new(255, 0, 0, 255)]);
    }

    #[test]
    fn retransmission_replaces_raster_and_discards_old_placements() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed([TRANSMIT, "\x1b_Ga=p,i=7,C=1\x1b\\"]);
        terminal.feed("\x1b_Ga=t,f=24,s=1,v=1,i=7;AAD/\x1b\\");
        assert!(terminal.images().is_empty());

        terminal.feed("\x1b_Ga=p,i=7,C=1\x1b\\");
        assert_eq!(terminal.images()[0].pixels(), [Rgba::new(0, 0, 255, 255)]);
    }

    #[test]
    fn kitty_deletion_leaves_sixel_and_uploads_follow_screen_lifecycle() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed([TRANSMIT, "\x1b_Ga=p,i=7,C=1,c=1,r=1\x1b\\", "\x1bPq~\x1b\\"]);
        assert_eq!(terminal.images().len(), 2);

        terminal.feed("\x1b[?1049h");
        terminal.feed("\x1b_Ga=p,i=7,C=1\x1b\\");
        assert!(terminal.images().is_empty());
        assert_eq!(terminal.primary_screen().images().len(), 2);

        terminal.feed(["\x1b[?1049l", "\x1b_Ga=d\x1b\\"]);
        assert_eq!(terminal.images().len(), 1);
        assert!(terminal.images()[0].kitty().is_none());
    }

    #[test]
    fn cursor_advance_and_scrolling_share_terminal_coordinates() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed(["\x1b[2;2H", "\x1b_Ga=T,f=24,s=1,v=1,c=2,r=1;/wAA\x1b\\"]);
        assert_eq!(terminal.cursor().position(), Some((3, 2)));
        assert_eq!((terminal.images()[0].col, terminal.images()[0].row), (1, 1));

        terminal.feed("\x1b[S");
        assert_eq!(terminal.images()[0].row, 0);
        terminal.feed("\x1b[S");
        assert!(terminal.images().is_empty());
    }

    #[test]
    fn decodes_png_and_zlib_without_losing_alpha() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed("\x1b_Ga=T,f=100,C=1;iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAEElEQVR4AQEFAPr/AAwiOE4BWQC1dQkMDgAAAABJRU5ErkJggg==\x1b\\");
        assert_eq!(terminal.images()[0].pixels(), [Rgba::new(12, 34, 56, 78)]);

        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&[4, 3, 2, 1], 6);
        let payload = STANDARD.encode(compressed);
        terminal.feed(format!("\x1b_Ga=T,s=1,v=1,o=z,C=1;{payload}\x1b\\").as_str());
        assert_eq!(terminal.images()[1].pixels(), [Rgba::new(4, 3, 2, 1)]);
    }

    #[test]
    fn drops_malformed_cancelled_and_oversized_images() {
        let mut terminal = Terminal::new(8, 4).unwrap();
        terminal.feed([
            "\x1b_Ga=T,f=24,s=1,v=1;/wAA\x18",
            "\x1b_Ga=T,f=24,s=1,v=1;/wAA\x1b[H",
            "\x1b_Ga=T,s=4294967295,v=4294967295;AAAA\x1b\\",
            "\x1b_Ga=T,f=24,s=1,v=1;bad!\x1b\\",
            "\x1b_Ga=T,f=24,s=1,v=1,m=1;/wAA\x1b\\",
            "\x1b_Ga=d\x1b\\",
            "\x1b_Gm=0;\x1b\\",
        ]);
        terminal.feed(format!("\x1b_Ga=T,s=1,v=1;{}\x1b\\", "A".repeat(MAX_APC_BYTES)).as_str());
        assert!(terminal.images().is_empty());
        terminal.feed("\x1b_Ga=T,f=24,s=1,v=1;/wAA\x1b\\");
        assert_eq!(terminal.images().len(), 1);
    }

    #[test]
    fn query_reports_capability_without_storing_and_obeys_quiet_mode() {
        #[derive(Default)]
        struct Replies(Vec<String>);

        impl Observer for Replies {
            type Output = Vec<String>;

            fn reply(&mut self, response: &str) {
                self.0.push(response.into());
            }

            fn end(&mut self, _: &mut Observation<'_>) -> Self::Output {
                core::mem::take(&mut self.0)
            }
        }

        let mut terminal = Terminal::new(8, 4).unwrap();
        let replies = terminal.feed_with(
            [
                "\x1b_Ga=q,f=24,s=1,v=1,i=7;/wAA\x1b\\",
                "\x1b_Ga=q,f=24,s=1,v=1,i=8,q=1;/wAA\x1b\\",
                "\x1b_Ga=p,i=7\x1b\\",
                "\x1b_Ga=p,i=8,q=2\x1b\\",
            ],
            (&mut Replies::default(), &mut Replies::default()),
        );
        assert_eq!(
            replies.0,
            [
                "\x1b_Gi=7;OK\x1b\\",
                "\x1b_Gi=7;ENOENT:image not found\x1b\\"
            ]
        );
        assert_eq!(replies.0, replies.1);
        assert!(terminal.images().is_empty());
    }
}
