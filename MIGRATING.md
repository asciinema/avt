# Migrating between avt versions

avt is still pre-1.0. The API is settling, but breaking changes remain possible.

Each section describes changes from the preceding version. If you skip versions,
read the relevant sections oldest-first. Examples use the API of their section.
This guide includes Git-tagged versions as well as crates.io releases.

[Unreleased](#unreleased) · [0.21](#021) · [0.20](#020) · [0.19](#019) · [0.18](#018) ·
[0.17](#017) · [0.16](#016) ·
[0.15](#015) · [0.14](#014) · [0.13](#013) · [0.12](#012) ·
[0.11](#011) · [0.10](#010) · [0.9](#09) · [0.8](#08) ·
[0.7](#07) · [0.6](#06) · [0.5](#05) · [0.1–0.4](#0104-legacy-vt)

## Unreleased

- `Cell` is no longer `Copy`; borrow cells or use `clone()` when an owned
  snapshot is needed. Replace iterator `.copied()` calls with `.cloned()`.
  Renderers should use `Cell::contents()` for the full grapheme cluster, since
  `Cell::char()` returns only its first scalar. Skip cells with `width() == 0`,
  which are the trailing columns of wide clusters.
- Standalone zero-width characters are attached to the preceding visible cell
  without advancing the cursor, or discarded if that cell is inaccessible,
  including when it exists only in scrollback. A cell's `contents()` may
  therefore include more than one grapheme cluster. Screen text, snapshots and
  dump/replay preserve attached characters; this does not add word wrapping.

## 0.21

Requires **Rust 1.86**, unchanged from 0.20.

- Physical terminal rows now use `Row` instead of `Line`. Rename
  `Screen::visible_lines()` to `visible_rows()`, `all_lines()` to `all_rows()`,
  and `line(index)` to `row(index)`. `Observer::evicted` now receives `&Row`.
- Rename `Line::is_wrapped()` to `Row::wraps_to_next()`: the flag indicates
  continuation into the following row. `Screen::text()` returns logical text
  lines formed by joining soft-wrapped rows.
- `Line<'a>` now represents a borrowed logical line, obtained with
  `Screen::line_at(row)`. Use `rows()` to access its physical rows and
  `row_range()` for their coordinates; negative rows refer to scrollback.
  If the beginning has been evicted, only the retained portion is returned.
- Rename `avt::parser::*` imports to `avt::ansi::*`. The root-level
  `avt::Parser` re-export remains available.
- Within `ansi`, rename `State` to `ParserState`, `Osc` to `OscOp`, and
  `ShellIntegration` to `ShellMarker`. The variants `Function::Osc` and
  `OscOp::ShellIntegration` keep their names.
- `SGR_OPS_INLINE_CAP` and `MODES_INLINE_CAP` are now private implementation
  details. Remove dependencies on these constants.
- Update exhaustive matches for `Function::Decst8c` (reset tab stops),
  `EdScope::ScrollAll` (`CSI 22 J`), and `DecMode::BracketedPaste` (mode 2004).
  `Terminal::bracketed_paste_mode()` exposes the tracked paste mode.

## 0.20

Requires **Rust 1.86**, unchanged from 0.19. The library is now `no_std` with
`alloc`, requiring an allocator and pointer-width atomics. Standard-library
applications can continue using it normally.

### Parser and operation changes

- Replace `text.chars().filter_map(|ch| parser.feed(ch))` with `parser.feed(text)`.
  Exhaust the returned iterator to consume the entire fragment.
- `Function<'a>::Print` holds `Cow<'a, str>` instead of `char`.
  Construct it with `Function::Print(text.into())` for `&str` or `String`.
  Parsed runs borrow the input and stop at controls or fragment boundaries.
  Observer `before`/`after` hooks surround whole runs.
- `Operation<'a>` and `IntoOperations<'a, Kind>` carry the text lifetime.
  Recording observers should store `Operation<'static>` using
  `operation.clone().into_owned()`. Parser consumers can collect owned functions
  with `parser.feed(text).map(Function::into_owned)`.
- Handle the new `Function::Decrsps(CursorPresentation)` variant in exhaustive
  matches. Dumps now use DECRSPS for cursor restoration; custom dump readers
  must support it.

### Batch retention

- Scrollback eviction now runs at the end of each `feed`, `execute`, or `resize`
  call, before `Observer::end`. Excess history remains available within the call
  and can temporarily exceed the retention limit.
- Preserve call boundaries for exact replay, especially when batching resizes.
  Split calls when finer eviction granularity is needed.
- `Observer::evicted` sees call-final state, not the state when each line entered
  history. Prune anchor metadata in `end`.
  RIS discards content without eviction callbacks; inspect it in `before`.

### Behavior changes

- DEL (`U+007F`) is ignored in the parser's Ground state instead of printed.
- `Observer::dirty` notifications are coalesced per `Print`/`Rep` action; do not
  assume one callback per character.
- Any size change, including width-only resizing, resets scrolling margins to
  the full screen while preserving origin mode.
- DECSTR enables autowrap and resets cursor-key mode to normal.

## 0.19

Requires **Rust 1.86**. Replace both `avt::Vt` and `avt::terminal::Terminal` with
`avt::Terminal`.

### Construction and screen access

| Previous API | Replacement |
| --- | --- |
| `Vt::new(cols, rows)` | `Terminal::new(cols, rows)?` |
| Builder with `.scrollback_limit(n)` | `Terminal::with_scrollback(cols, rows, Some(n))?` |
| `terminal::Terminal::new((cols, rows), limit)` | `Terminal::with_scrollback(cols, rows, limit)?` |
| Default unlimited history | `Terminal::with_scrollback(cols, rows, None)?` |
| `feed_str(text)` | `feed(text)` |
| `view()` | `screen().visible_lines()` |
| `lines()` | `screen().all_lines()` |
| `line(row)` | `screen().line(row)`, returning `Option<&Line>` |
| `text()` | `primary_screen().text()` |
| Cursor conversion to `Option<(usize, usize)>` | `cursor().position()` |
| `terminal::BufferType`, `active_buffer_type()` | `ScreenKind`, `active_screen_kind()` |

`Terminal::new` retains **no scrollback**. Constructors return `InvalidSize` for
zero dimensions; `resize` clamps dimensions to at least one.

### Change tracking and text collection

Plain `feed`, `execute`, and `resize` return `()`. Use their `_with` variants with
`avt::observer::DirtyRows` instead of `Changes.lines`, and `Transcript` instead of
`util::TextCollector` or `TextUnwrapper`:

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

Reuse observers for every mutation, including resizes. `DirtyRows` starts with a
full repaint; track cursor changes separately. `Transcript` collects primary-screen
text: consume each report and call `finish` at the end. For raw evicted lines,
replace `Changes.scrollback` or `gc()` with an `Observer::evicted` hook.

### Other changes

- `Color::RGB` holds `avt::Rgb` instead of `rgb::RGB8`.
  Construct colors with `Color::rgb(r, g, b)`.
- Import `Cursor` from the crate root. Tuple comparisons are removed; compare
  `(cursor.col, cursor.row)` instead.
- Replace `Cell::is_default()` with a comparison against `Cell::default()`.
- Low-level terminal users: rename `cursor_keys_app_mode()` to
  `cursor_key_app_mode()`. `dump()` now returns a string to pass to `feed()`.
- Parser consumers must handle the new `Function::Osc` variant for OSC 133 markers.
- ED2 (`\x1b[2J`) preserves occupied primary rows in scrollback (subject to the
  retention limit) and makes them available to `Transcript`.
- Resizing reflows the primary screen even while alternate is active, and clips or
  pads the alternate screen instead of reflowing it.

## 0.18

- `Cell::width()` returns `u8` instead of `usize`; use `usize::from(cell.width())`
  when needed for indexing. `Cell::set` is removed; obtain cells from terminal output.
- `Function::Sgr`, `Sm`/`Rm`, and `Decset`/`Decrst` use `SgrOps`, `AnsiModes`, and
  `DecModes` instead of vectors. Convert vectors with `.into()`, for example
  `Function::Sgr(vec![SgrOp::Reset].into())`. Public slice access is available in 0.19.
- The low-level `terminal::Terminal::dump()` returns `Vec<Function>` instead of a
  string. Replay those functions with `execute()`. `Vt::dump()` still returns a string.

## 0.17

Requires **Rust 1.82**, up from 1.70.

`Vt::view()` and `Vt::lines()` return iterators instead of slices. Remove `.iter()`
from iterator chains; use `line(row)` for visible-row access or collect the
iterator when you need an owned collection.

## 0.16

- Wide characters occupy two cells: a width-2 character followed by a width-0
  continuation. Render the character once and skip the continuation cell.
  `Line::chars()` and `text()` already omit continuation cells.
- `Cell::from(char)` is removed. Obtain cells from terminal output instead.

## 0.15

- Use `Vt::resize(cols, rows)` instead of feeding XTWINOPS resize sequences
  (`\x1b[8;{rows};{cols}t`), which are now ignored by the terminal.
- Remove `.resizable(...)` from builder chains and stop reading `Changes.resized`.
  Explicit `resize()` returns `Changes` with dirty rows and evicted scrollback.

**0.15.1:** `Line::dump()` is removed. Use `Vt::dump()` for a terminal snapshot,
or serialize individual lines yourself from their cells and pens.

## 0.14

- `Line::cells()` returns `&[Cell]` instead of an iterator of `(char, Pen)` pairs.
  Use `cell.char()` and `cell.pen()`; indexed cells also use these accessors.
- `Segment`, `Line::segments()`, and `Line::group()` are removed. Use
  `line.chunks(|a, b| a.pen() != b.pen())` for runs with matching styles. The
  predicate receives adjacent cells and returns `true` to start a new chunk;
  each chunk is a `Vec<Cell>`.
- Built-in Serde serialization is removed. Convert colors, pens, and cell content
  into your application's serializable types.

## 0.13

Requires **Rust 1.70**.

- `Vt::feed_str()` returns `Changes` instead of a tuple. Read `.lines` and
  `.resized`; consume `.scrollback` if you need evicted lines. Drop the report
  before borrowing the terminal again. `feed_str_sc()` is removed.
- Replace `TextCollector::new(vt, output)` with `TextCollector::new(vt)`.
  Consume the iterators returned by `feed_str()` and `resize()` instead of
  implementing `TextCollectorOutput`. `flush()` consumes the collector and
  returns the remaining `Vec<String>`.
- Replace `arrow_key_app_mode()` with `cursor_key_app_mode()`.
- Standalone parser users: `Executor` and `Parser::feed_str()` are removed.
  Use `input.chars().filter_map(|ch| parser.feed(ch))` to obtain functions.
  `ops::Operation` becomes `parser::Function`; numeric parameters use `u16`
  and modes, erasures, and SGR use typed enums instead of `Param` values.
  Update matches, including `Sc`/`Rc` → `Decsc`/`Decrc` and
  `PrvSm`/`PrvRm` → `Decset`/`Decrst`.

## 0.12

Standalone parser users must replace the individual `Executor` callbacks with
`execute(&mut self, op: avt::ops::Operation)` and match on the operation.
`parser::Param` moves to `ops::Param`; `parser::Params` is no longer public.

## 0.11

- For custom parser executors, `Params::iter()` and `as_slice()` now expose
  `Param` values instead of `u16`. Use `Param::as_slice()` to read the numeric
  parts of colon-separated parameters.
- Bounded scrollback is trimmed in batches and can temporarily exceed the
  configured limit.

**0.11.1:** No migration required.

## 0.10

- **0.10.0:** Serialized segments change from `[text, pen]` tuples to objects
  with `text`, `pen`, and `offset` fields. Update consumers of serialized output.
- **0.10.1:** Serialized offsets count display columns rather than characters.
  Segments also split when character widths differ, not just when styles differ.
- **0.10.2:** `Line::group()` predicates receive `(&char, usize)` instead of
  `&char`; change `|ch| ...` to `|ch, width| ...` (or `|ch, _| ...`). Serialized
  segments gain a `charWidth` field.
- **0.10.3:** No migration required.

## 0.9

No migration required. This is the first version published to crates.io as `avt`.

## 0.8

- **0.8.0:** Primary scrollback is retained without a limit by default. Use
  `Vt::with_scrollback_limit(cols, rows, Some(n))` to bound it, or `Some(0)` to
  retain no history. `lines()` returns a slice instead of an iterator; add
  `.iter()` when using iterator methods.
- **0.8.1:** No migration required.
- **0.8.2:**
  - `lines()` now includes scrollback; use `view()` for visible rows.
  - Replace the `cols` and `rows` fields with `size()`, and assignment to
    `resizable` with `resizable(bool)`. `Vt::state` is removed; use the standalone
    `parser::Parser` if you need parser-state access.
  - `cursor()` returns `(col, row, visible)` instead of `Option<(col, row)>`.
- **0.8.3:**
  - Replace `with_scrollback_limit(...)` with
    `Vt::builder().size(cols, rows).scrollback_limit(n).build()`.
    Omit `.scrollback_limit(...)` for unlimited history. Move `resizable(bool)`
    into the builder chain as well.
  - `cursor()` returns a struct with `col`, `row`, and `visible` fields.
    Use `.into()` when you need `Option<(usize, usize)>`.

## 0.7

- **0.7.0:** `feed_str()` returns `(dirty_rows, resized)` instead of just dirty
  rows. The `columns` field becomes `cols`. The root `State` type is no longer
  exported.
- **0.7.1:** No migration required.
- **0.7.2–0.7.3:** XTWINOPS resizing is disabled, with no public opt-in. If you
  rely on it, use 0.7.4 or later. In 0.7.3, `CSI e` correctly moves the cursor
  down instead of up.
- **0.7.4:** Set `vt.resizable = true` to enable XTWINOPS resizing. Resizing now
  reflows wrapped lines instead of simply clipping or padding them.

## 0.6

Replace `get_line(row)` with `line(row).segments()`, and `get_lines()` with
iteration over `lines()` and each line's `segments()`. `lines()` now yields
borrowed `Line` values instead of owned vectors of `(char, Pen)` pairs; use
`Line::cells()` for those pairs and `.collect()` when you need owned results.

## 0.5

- **0.5.0:** `Pen` fields become private and `Intensity` is no longer exported.
  Read styles through `foreground()`, `background()`, and `is_*()` accessors
  such as `is_bold()` and `is_faint()`.
- **0.5.1:** The project is renamed from `vt` to `avt`, and `VT` becomes `Vt`.
  Update Git dependency declarations and imports from `vt::VT` to `avt::Vt`.

## 0.1–0.4 (legacy `vt`)

These versions predate the `avt` name. Versions 0.1–0.3 are recorded in manifest
history but have no Git tags; the initial 0.1 development history is the baseline.

- **0.2:** No migration required.
- **0.3:** Replace `get_cursor()` with `cursor()`. Constructors now require
  nonzero columns and rows.
- **0.4:** Replace the public `Pen::bold` boolean with `Pen::intensity`, using
  `Intensity::Normal`, `Bold`, or `Faint`.
