//! Every fixed number of the cartridge v2 format lives here.

/// Image width in pixels.
pub const WIDTH: u32 = 640;
/// The cover is a WIDTH x COVER_HEIGHT square at the top of the image.
pub const COVER_HEIGHT: u32 = 640;
/// Human-readable title row under the cover. Carries no data.
pub const TITLE_HEIGHT: u32 = 32;
/// Solid border rows above and below the data band.
pub const BORDER_HEIGHT: u32 = 2;
/// Locator marks on the left and right edge of every data row.
pub const MARK_WIDTH: u32 = 8;
/// Usable pixels per data row.
pub const DATA_WIDTH: u32 = WIDTH - 2 * MARK_WIDTH;
/// Payload bytes per data row (R, G and B of each usable pixel).
pub const ROW_BYTES: usize = DATA_WIDTH as usize * 3;
/// Data band height is a multiple of ROW_STEP within MIN_ROWS..=MAX_ROWS.
pub const MIN_ROWS: u32 = 16;
pub const MAX_ROWS: u32 = 512;
pub const ROW_STEP: u32 = 16;
/// First data row.
pub const DATA_TOP: u32 = COVER_HEIGHT + TITLE_HEIGHT + BORDER_HEIGHT;
/// Rows that are not data: cover, title and both borders.
pub const FIXED_HEIGHT: u32 = DATA_TOP + BORDER_HEIGHT;

/// Largest payload a full data band holds; also the cap on the pxCa chunk.
pub const MAX_PAYLOAD: usize = ROW_BYTES * MAX_ROWS as usize;
/// Largest PNG file the loader will look at.
pub const MAX_PNG_FILE: usize = 16 * 1024 * 1024;

pub const HEADER_LEN: usize = 64;
pub const TABLE_ENTRY_LEN: usize = 16;
pub const MAX_SECTIONS: usize = 16;
pub const MAX_SECTION_RAW: usize = 8 * 1024 * 1024;
pub const MAX_TOTAL_RAW: usize = 16 * 1024 * 1024;
/// Decompressed / compressed, per section.
pub const MAX_RATIO: usize = 64;

pub const MAX_FILES: usize = 256;
pub const MAX_PATH_BYTES: usize = 255;
pub const MAX_PATH_DEPTH: usize = 8;
pub const MAX_JSON_DEPTH: usize = 32;

pub const MAX_TITLE_CHARS: usize = 64;
pub const MAX_AUTHOR_CHARS: usize = 64;
pub const MAX_IDENT_CHARS: usize = 64;
pub const MAX_TICK_RATE: u32 = 240;
pub const MAX_COVER_TICK: u64 = 1_000_000;
/// Largest integer JSON readers in every language agree on.
pub const MAX_SEED: u64 = (1 << 53) - 1;

pub const MAX_SPRITE_SIDE: u16 = 256;

/// Image height for a data band of `rows` rows.
pub const fn height_for_rows(rows: u32) -> u32 {
    FIXED_HEIGHT + rows
}

/// Smallest legal data band that holds `len` payload bytes, if any.
pub fn rows_for_payload(len: usize) -> Option<u32> {
    let needed = len.div_ceil(ROW_BYTES) as u32;
    let rows = needed.max(MIN_ROWS).div_ceil(ROW_STEP) * ROW_STEP;
    (rows <= MAX_ROWS).then_some(rows)
}
