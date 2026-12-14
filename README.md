# avt - asciinema virtual terminal

[![Test](https://github.com/asciinema/avt/actions/workflows/test.yml/badge.svg)](https://github.com/asciinema/avt/actions/workflows/test.yml)
[![Crates.io](https://img.shields.io/crates/v/avt.svg)](https://crates.io/crates/avt)

avt is asciinema's implementation of virtual terminal emulator written in Rust.

It is used by [asciinema CLI](https://github.com/asciinema/asciinema),
[asciinema player](https://github.com/asciinema/asciinema-player), [asciinema
server](https://github.com/asciinema/asciinema-server) and [asciinema gif
generator](https://github.com/asciinema/agg).

avt parses text and control sequences, maintains virtual screen state, and
provides synchronous observers of terminal operations.

avt consists of:

- parser for ANSI-compatible video terminal based on [excellent state diagram by Paul Williams](https://www.vt100.net/emu/dec_ansi_parser),
- virtual screen buffers (primary/alternate) in a form of character grid with additional color/styling attributes,
- API for feeding text or parsed actions and querying screen buffers and cursor position,
- composable observers for dirty rows, primary-text transcripts, and OSC 133 shell integration.

avt could serve as the emulation component of a full terminal emulator, but the
following are outside its scope:

- user input handling, such as keyboard and mouse events,
- rendering (see [asciinema player](https://github.com/asciinema/asciinema-player) and [agg](https://github.com/asciinema/agg)).

avt doesn't try to 100% replicate any specific terminal variant like VT102 or VT520,
instead it implements most control sequences supported by modern terminal emulators
like Gnome Console, WezTerm, Alacritty, iTerm2, Ghostty, mosh etc.

## Usage

Requires Rust 1.86 or later:

```toml
[dependencies]
avt = "0.21"
```

The library is unconditionally `no_std` with `alloc`, requiring an allocator and
pointer-width atomics. Supported targets are Linux x86-64/ARM64, macOS ARM64,
and WebAssembly (`wasm32-unknown-unknown`).

```rust
use avt::Terminal;

fn main() -> Result<(), avt::InvalidSize> {
    let mut terminal = Terminal::new(80, 24)?;
    terminal.feed("hello\r\nworld");

    let row = terminal.screen().row(1).unwrap();

    assert_eq!(row.text().trim_end(), "world");
    assert_eq!(terminal.cursor().position(), Some((5, 1)));

    Ok(())
}
```

`Terminal::new` retains no scrollback. Use
`Terminal::with_scrollback(80, 24, Some(1_000))` for bounded primary history, or
`None` for unlimited retention. Both constructors reject zero dimensions.
Caller-requested resizes clamp dimensions to at least one.

Plain `feed`, `execute`, and `resize` return `()`. Their `_with` variants return
the observer's report. Feed accepts strings, characters, and flat iterables;
`Parser` can also parse independently for `Terminal::execute`.

For incremental rendering, use `DirtyRows` to identify rows to repaint:

```rust
use avt::observer::DirtyRows;
use avt::Terminal;

fn main() -> Result<(), avt::InvalidSize> {
    let mut terminal = Terminal::new(80, 24)?;
    let mut dirty = DirtyRows::new();
    let row_indices = terminal.feed_with("hello\r\nworld", &mut dirty);

    for row_index in row_indices {
        let row = terminal.screen().row(row_index).unwrap();
        // Render row.cells(), or inspect row.text().
    }

    let cursor = terminal.cursor().position();

    Ok(())
}
```

Keep observers across calls and pass them through every mutation, including
resizes. `DirtyRows` reports a full repaint on its first call; cursor-only changes
must be tracked separately. Observers compose as tuples:

```rust
use avt::observer::{DirtyRows, Transcript};
use avt::Terminal;

fn main() -> Result<(), avt::InvalidSize> {
    let mut terminal = Terminal::new(80, 24)?;
    let mut dirty = DirtyRows::new();
    let mut transcript = Transcript::new();
    let (rows, mut lines) = terminal.feed_with("hello\r\n", (&mut dirty, &mut transcript));
    lines.extend(transcript.finish(&terminal));

    Ok(())
}
```

`Transcript` collects plain-text output from the primary screen, joining
soft-wrapped rows and preserving text as it scrolls out of view. Call `finish`
to collect the remaining content. Alternate-screen content is excluded.

avt is still pre-1.0. The API is settling, but breaking changes remain
possible. See the [migration guide](MIGRATING.md) if you're migrating from an
earlier version.

### Sixel graphics

Sixel sequences add raster images to the screen at the cursor. A renderer can
read the active screen's images in paint order through `Terminal::images()`
or query a particular screen through `Screen::images()`.

Set the renderer's cell dimensions before feeding Sixel data so the terminal
can track which image cells later text or erases cover:

```rust
use avt::Terminal;

fn main() -> Result<(), avt::InvalidSize> {
    let mut terminal = Terminal::new(80, 24)?;
    terminal.set_cell_size(8, 16);
    terminal.feed("\x1bPq#0;2;100;0;0@\x1b\\");

    let image = &terminal.images()[0];
    assert_eq!((image.col, image.row), (0, 0));
    assert_eq!((image.width(), image.height()), (1, 6));
    assert_eq!(image.pixels()[0].a, 255);
    assert_eq!(image.pixels()[1].a, 0);
    Ok(())
}
```

Use the zero-based cell anchor to position each image over the text grid. Clip
to the viewport, alpha-composite the row-major RGBA pixels, and skip footprint
cells marked by `Image::is_occluded()`. Without a cell size, images still
expose their anchor and pixels, and their occlusion mask is empty. Image
placement reports repaint rows through `DirtyRows`.

Images belong to their screen and scroll with their anchor. An image is
dropped when its anchor scrolls out of the scroll region. A full-screen
erase, terminal resize, or reset clears the affected images.
`Terminal::dump()` omits placed images.

### Kitty Graphics

avt replays direct Kitty Graphics uploads. It accepts Base64-encoded RGB,
RGBA, and PNG, including chunked uploads and zlib compression. Uploads can
be displayed immediately or stored by image ID or number for later placement.
Delete commands can remove placements while retaining their rasters, or
release rasters when no placement still uses them. With a stored image ID,
`a=d,d=i,i=7,p=2` removes placement 2 and keeps the raster available for
`a=p,i=7`. The uppercase selector `d=I` releases the raster once its last
placement is removed. Finishing a chunked upload with `a=t` stores the
raster and leaves the visible frame unchanged.

```rust
use avt::Terminal;

fn main() -> Result<(), avt::InvalidSize> {
    let mut terminal = Terminal::new(80, 24)?;
    terminal.set_cell_size(8, 16);
    terminal.feed("\x1b_Ga=T,f=32,s=1,v=1,i=7,C=1;/wAAgA==\x1b\\");

    let image = &terminal.images()[0];
    assert_eq!(image.kitty().unwrap().source, (0, 0, 1, 1));
    assert_eq!(image.pixels()[0].a, 128);
    Ok(())
}
```

Use `Image::kitty()` to read the crop rectangle, pixel offsets, requested
cell dimensions, and stacking order. Sample the source rectangle from the
shared RGBA raster, preserve its aspect ratio when scaling, and clip to
the viewport. Draw placements with negative z-index below text and
nonnegative placements above it. Kitty placements use stacking order for
text overlap. The Sixel occlusion mask applies to Sixel images. The crop
rectangle is measured in source pixels, the offsets in pixels within the
anchor cell, and the requested extent in destination cells. A zero extent
on an axis asks the renderer to size that axis automatically.

The Swash and resvg backends in [agg](https://github.com/asciinema/agg) were
validated locally against this API. Decoded GIF frames verified cropping,
scaling, offsets, alpha blending, stacking, scrolling, and deletion. The
Sixel and graphics-free fixtures produced identical output before and
after enabling Kitty support.

Pass the cell pixel size before replay so the terminal can calculate the
placement footprint for cursor movement and cell-based deletion. Images
scroll with their screen, and a placement leaves the visible state when its
anchor scrolls out of the region. Full-screen erase and resize clear visible
placements. Kitty uploads and completed placements are omitted from dumps.

`Observer::reply()` can forward Kitty acknowledgements and query responses
to a live application. The default observer discards them for replay. The
implementation covers static, cursor-anchored, in-band images. File and
shared-memory transfers, indexed-color uploads, animation, Unicode
placeholders, and relative placements are outside this implementation.
See the [Kitty Graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/).

### Examples

Run an example with `cargo run --example NAME`:

| Example | Purpose |
| --- | --- |
| `text` | Read text and control sequences from stdin and print a transcript |
| `render` | Repaint dirty rows and cursor positions |
| `dump_restore` | Initialize a second terminal from a state dump and continue processing input |
| `history` | Reconstruct submitted commands from OSC 133 markers |
| `prompt_markers` | Locate prompt annotations and track their outcomes after reflow |
| `command_timestamps` | Associate submitted commands with application-provided prompt-start times |
| `index_text` | Compose a custom primary-text indexer with shell tracking |
| `slice` | Keep operations needed to reproduce selected screen cells and the cursor |

## Development

To work on avt, first download the source code:

```sh
git clone https://github.com/asciinema/avt
cd avt
```

The recommended way to get the toolchain is the Nix dev shell, which provides
everything needed and just works:

```sh
nix develop
```

If you don't use Nix, you need the Rust toolchain (1.86 or later) with Cargo,
installed via your system package manager or [rustup](https://rustup.rs/).

Then build the library with:

```sh
cargo build
```

To run the test suite:

```sh
cargo test
cargo fmt --check
cargo clippy --all-targets --all-features
```

To run the benchmarks:

```sh
cargo bench
```

For benchmark smoke checks without timing, use `cargo bench --bench NAME -- --test`
with `parser`, `terminal`, or `charset`.

`./fuzz.sh` repeatedly runs property tests.

If you'd like to propose or submit any changes, please read the
[contribution guidelines](CONTRIBUTING.md) first.

## Donations

Sustainability of asciinema development relies on donations and sponsorships.

Please help the software project you use and love. Become a
[supporter](https://docs.asciinema.org/donations/#individuals) or a [corporate
sponsor](https://docs.asciinema.org/donations/#corporate-sponsorship).

asciinema is sponsored by:

- [Brightbox](https://www.brightbox.com/)

## Consulting

If you're interested in customization of avt or any other asciinema component
to suit your corporate needs, check [asciinema consulting
services](https://docs.asciinema.org/consulting/).

## License

© 2019 Marcin Kulik.

All code is licensed under the Apache License, Version 2.0. See LICENSE file for details.
