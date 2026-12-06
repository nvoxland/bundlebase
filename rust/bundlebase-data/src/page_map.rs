//! Page map for line-oriented formats (CSV, JSON Lines).
//!
//! Breaks a file into page groups of ~5MB each. Each page records its
//! byte offset and starting row number. Given a logical row number,
//! binary search finds the containing page, then newline scanning
//! within the page locates the exact row.
//!
//! The layout file also stores per-column statistics captured at attach
//! time, avoiding re-scans for profiling and enabling query optimizations.
//!
//! # File Format (`block.layout.pagemap`)
//!
//! ```text
//! Magic:        "BBPMAP01" (8 bytes)
//! Version:      u8 (1 byte)
//! Row count:    u64 little-endian (8 bytes)
//! File size:    u64 little-endian (8 bytes)
//! Page count:   u32 little-endian (4 bytes)
//! Stats offset: u64 little-endian (8 bytes)  — byte offset of stats blob
//! Pages:        [(physical_start: u64, row_begin: u32); page_count]  — 12 bytes each
//! Stats blob:   JSON-encoded Vec<ColumnStats> (positional: index = column order in file)
//! ```

use crate::layout_cache::load_layout_cached;
use crate::page_map_data_source::LineOrientedFormat;
use bundlebase_common::BundlebaseError;
use bundlebase_io::plugin::object_store::ObjectStoreFile;
use bundlebase_io::{IOReadFile, IOReadWriteDir};
use bytes::Bytes;
use futures::StreamExt;
use object_store::{GetOptions, GetRange, ObjectStore};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

const MAGIC_BYTES: &[u8; 8] = b"BBPMAP01";
const VERSION: u8 = 1;
const HEADER_SIZE: usize = 8 + 1 + 8 + 8 + 4 + 8; // magic + version + row_count + file_size + page_count + stats_offset

/// Typed min/max/histogram-bound value stored in layout files.
///
/// Covers all orderable Arrow scalar types. Non-orderable types (List, Struct, Map)
/// are excluded — no statistics system computes min/max for them.
///
/// Serialized via postcard (the layout file's stats blob format). The
/// default externally-tagged serde representation is used because postcard
/// does not support `#[serde(tag = ..., content = ...)]` adjacent tagging.
///
/// For CSV/JSONL columns: `Float64` when `is_all_numeric`, `Utf8` otherwise.
/// For Parquet columns: the native Arrow type from the schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StatValue {
    Int8(i8),
    Int16(i16),
    Int32(i32),
    Int64(i64),
    UInt8(u8),
    UInt16(u16),
    UInt32(u32),
    UInt64(u64),
    Float32(f32),
    Float64(f64),
    Utf8(String),
    Boolean(bool),
    /// Days since Unix epoch (Arrow Date32)
    Date32(i32),
    /// Milliseconds since Unix epoch (Arrow Date64)
    Date64(i64),
    TimestampSecond(i64),
    TimestampMillisecond(i64),
    TimestampMicrosecond(i64),
    TimestampNanosecond(i64),
    Time32Second(i32),
    Time32Millisecond(i32),
    Time64Microsecond(i64),
    Time64Nanosecond(i64),
}

impl StatValue {
    /// Compare this value against a query predicate `IndexedValue`.
    /// Returns `None` when the types are not in the same orderable family.
    ///
    /// Numeric types (Int* / UInt* / Float*) all compare via f64 — acceptable for
    /// pruning since false negatives only add scanned pages, never wrong results.
    /// Timestamp variants all compare via their raw i64 tick count.
    pub fn compare_to_indexed(
        &self,
        other: &bundlebase_index::IndexedValue,
    ) -> Option<std::cmp::Ordering> {
        use bundlebase_index::IndexedValue;
        match other {
            IndexedValue::Int64(q) => self.as_f64().and_then(|s| s.partial_cmp(&(*q as f64))),
            IndexedValue::Float64(q) => self.as_f64().and_then(|s| s.partial_cmp(&q.0)),
            IndexedValue::Utf8(q) => {
                if let StatValue::Utf8(sv) = self {
                    Some(sv.as_str().cmp(q.as_str()))
                } else {
                    None
                }
            }
            IndexedValue::Boolean(q) => {
                if let StatValue::Boolean(sv) = self {
                    Some(sv.cmp(q))
                } else {
                    None
                }
            }
            IndexedValue::Timestamp(q) => self.as_timestamp_i64().map(|s| s.cmp(q)),
            IndexedValue::Null => None,
        }
    }

    /// Convert numeric variants to f64 for cross-type comparison.
    fn as_f64(&self) -> Option<f64> {
        match self {
            StatValue::Int8(n) => Some(*n as f64),
            StatValue::Int16(n) => Some(*n as f64),
            StatValue::Int32(n) => Some(*n as f64),
            StatValue::Int64(n) => Some(*n as f64),
            StatValue::UInt8(n) => Some(*n as f64),
            StatValue::UInt16(n) => Some(*n as f64),
            StatValue::UInt32(n) => Some(*n as f64),
            StatValue::UInt64(n) => Some(*n as f64),
            StatValue::Float32(f) => Some(*f as f64),
            StatValue::Float64(f) => Some(*f),
            _ => None,
        }
    }

    /// Convert temporal variants to their raw i64 tick count for comparison
    /// against `IndexedValue::Timestamp` (nanoseconds since epoch).
    fn as_timestamp_i64(&self) -> Option<i64> {
        match self {
            StatValue::TimestampSecond(n)
            | StatValue::TimestampMillisecond(n)
            | StatValue::TimestampMicrosecond(n)
            | StatValue::TimestampNanosecond(n)
            | StatValue::Date64(n)
            | StatValue::Time64Microsecond(n)
            | StatValue::Time64Nanosecond(n)
            | StatValue::Int64(n) => Some(*n),
            StatValue::Date32(n) | StatValue::Time32Second(n) | StatValue::Time32Millisecond(n) => {
                Some(*n as i64)
            }
            _ => None,
        }
    }

    /// Compare this value to another `StatValue` of the same type.
    /// Returns `None` if types differ or the comparison is not defined (e.g., NaN).
    pub fn cmp_to_stat(&self, other: &StatValue) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (StatValue::Int8(a), StatValue::Int8(b)) => Some(a.cmp(b)),
            (StatValue::Int16(a), StatValue::Int16(b)) => Some(a.cmp(b)),
            (StatValue::Int32(a), StatValue::Int32(b)) => Some(a.cmp(b)),
            (StatValue::Int64(a), StatValue::Int64(b)) => Some(a.cmp(b)),
            (StatValue::UInt8(a), StatValue::UInt8(b)) => Some(a.cmp(b)),
            (StatValue::UInt16(a), StatValue::UInt16(b)) => Some(a.cmp(b)),
            (StatValue::UInt32(a), StatValue::UInt32(b)) => Some(a.cmp(b)),
            (StatValue::UInt64(a), StatValue::UInt64(b)) => Some(a.cmp(b)),
            (StatValue::Float32(a), StatValue::Float32(b)) => a.partial_cmp(b),
            (StatValue::Float64(a), StatValue::Float64(b)) => a.partial_cmp(b),
            (StatValue::Utf8(a), StatValue::Utf8(b)) => Some(a.cmp(b)),
            (StatValue::Boolean(a), StatValue::Boolean(b)) => Some(a.cmp(b)),
            (StatValue::Date32(a), StatValue::Date32(b)) => Some(a.cmp(b)),
            (StatValue::Date64(a), StatValue::Date64(b)) => Some(a.cmp(b)),
            (StatValue::TimestampSecond(a), StatValue::TimestampSecond(b)) => Some(a.cmp(b)),
            (StatValue::TimestampMillisecond(a), StatValue::TimestampMillisecond(b)) => {
                Some(a.cmp(b))
            }
            (StatValue::TimestampMicrosecond(a), StatValue::TimestampMicrosecond(b)) => {
                Some(a.cmp(b))
            }
            (StatValue::TimestampNanosecond(a), StatValue::TimestampNanosecond(b)) => {
                Some(a.cmp(b))
            }
            (StatValue::Time32Second(a), StatValue::Time32Second(b)) => Some(a.cmp(b)),
            (StatValue::Time32Millisecond(a), StatValue::Time32Millisecond(b)) => Some(a.cmp(b)),
            (StatValue::Time64Microsecond(a), StatValue::Time64Microsecond(b)) => Some(a.cmp(b)),
            (StatValue::Time64Nanosecond(a), StatValue::Time64Nanosecond(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }

    /// Human-readable string representation for display (e.g., DESCRIBE histogram output).
    pub fn display(&self) -> String {
        match self {
            StatValue::Int8(n) => n.to_string(),
            StatValue::Int16(n) => n.to_string(),
            StatValue::Int32(n) => n.to_string(),
            StatValue::Int64(n) => n.to_string(),
            StatValue::UInt8(n) => n.to_string(),
            StatValue::UInt16(n) => n.to_string(),
            StatValue::UInt32(n) => n.to_string(),
            StatValue::UInt64(n) => n.to_string(),
            StatValue::Float32(f) => f.to_string(),
            StatValue::Float64(f) => f.to_string(),
            StatValue::Utf8(s) => s.clone(),
            StatValue::Boolean(b) => b.to_string(),
            StatValue::Date32(n) => n.to_string(),
            StatValue::Date64(n) => n.to_string(),
            StatValue::TimestampSecond(n) => n.to_string(),
            StatValue::TimestampMillisecond(n) => n.to_string(),
            StatValue::TimestampMicrosecond(n) => n.to_string(),
            StatValue::TimestampNanosecond(n) => n.to_string(),
            StatValue::Time32Second(n) => n.to_string(),
            StatValue::Time32Millisecond(n) => n.to_string(),
            StatValue::Time64Microsecond(n) => n.to_string(),
            StatValue::Time64Nanosecond(n) => n.to_string(),
        }
    }
}

/// String distribution profile for a column (only present when the column is not all-numeric).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StringProfile {
    /// Minimum non-null value length in bytes.
    pub min_len: u32,
    /// Maximum non-null value length in bytes.
    pub max_len: u32,
    /// Average non-null value length in bytes.
    pub avg_len: f32,
    /// Fraction of non-null values that are pure ASCII (0.0–1.0).
    pub pct_ascii: f32,
}

/// One bucket in a value-distribution histogram.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistogramBucket {
    /// Inclusive lower bound of the bucket (typed value).
    /// For numeric columns the bucket represents an equal-width interval.
    /// For string columns it represents an equal-height (decile) interval.
    pub lower_bound: StatValue,
    /// Number of sampled values that fall in this bucket.
    pub count: u64,
}

/// Per-column statistics captured at attach time for CSV/JSONL blocks.
///
/// Statistics are indexed positionally — index N corresponds to column N in the file schema.
/// Stored in the layout file to avoid re-scanning the data for profiling or optimization.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ColumnStats {
    /// Number of null (empty) values in the column.
    pub null_count: u64,
    /// Minimum value seen (typed), or None if all values were null.
    pub min: Option<StatValue>,
    /// Maximum value seen (typed), or None if all values were null.
    pub max: Option<StatValue>,
    /// Top 10 most frequent non-null values with their counts.
    pub top_values: Vec<(String, u64)>,
    /// True if every non-null value in the column can be parsed as f64.
    pub is_all_numeric: bool,
    /// True if values are strictly increasing (numeric order if is_all_numeric, else lexicographic).
    pub is_strictly_increasing: bool,
    /// True if values are strictly decreasing (numeric order if is_all_numeric, else lexicographic).
    pub is_strictly_decreasing: bool,
    /// Approximate count of distinct non-null values. Up to 2000 tracked exactly; higher
    /// cardinality columns report the last known count before pruning.
    pub distinct_count: u64,
    /// Per-page statistics, positional: index i corresponds to layout.pages[i].
    pub page_stats: Vec<PageStats>,
    /// String distribution profile. None when is_all_numeric (string lengths of numbers
    /// are not meaningful) or when the column has no non-null values.
    pub string_profile: Option<StringProfile>,
    /// 10-bucket histogram of value distribution.
    /// Equal-width over [min, max] for numeric columns; equal-height (decile) for string columns.
    /// Built from a reservoir sample of up to 1000 values.
    pub histogram: Vec<HistogramBucket>,
}

/// Statistics for a single page of a column.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PageStats {
    /// Minimum non-null value seen in this page (typed), or None.
    pub min: Option<StatValue>,
    /// Maximum non-null value seen in this page (typed), or None.
    pub max: Option<StatValue>,
    /// Approximate distinct count for this page. Exact up to 500; capped at 500 for
    /// high-cardinality pages (true distinct count is ≥ 500 when this value is 500).
    pub distinct_count: u64,
    /// Serialized 8KB (65536-bit, 3-hash FNV-1a) bloom filter for per-page equality pruning.
    /// None when this page has ≥ 500 distinct values (FP rate rises above ~0.01% at that point).
    pub bloom_filter: Option<Vec<u8>>,
}

/// Default page size: 5MB
pub const DEFAULT_PAGE_SIZE: usize = 5 * 1024 * 1024;

/// A single page group entry: the byte offset where it starts and the
/// logical row number it begins at.
#[derive(Debug, Clone, PartialEq)]
pub struct PageGroup {
    /// Byte offset in the file where this page starts
    pub physical_start: u64,
    /// First logical row number in this page (0-indexed within the block)
    pub row_begin: u32,
}

/// Page map for a line-oriented file.
///
/// Maps logical row numbers to physical byte ranges by dividing the file
/// into pages of approximately `DEFAULT_PAGE_SIZE` bytes.
/// Also carries per-column statistics captured at attach time.
#[derive(Debug, Clone)]
pub struct PageMap {
    /// Total number of data rows in the file
    pub total_rows: u64,
    /// Total file size in bytes
    pub file_size: u64,
    /// Page group entries, sorted by row_begin
    pub pages: Vec<PageGroup>,
    /// Per-column statistics, positional (index = column order in file schema).
    /// Empty when no stats were computed (e.g., layout loaded from storage with old format).
    pub column_stats: Vec<ColumnStats>,
    /// True when a newline was seen inside a double-quoted value during the
    /// build scan — the file needs CSV `newlines_in_values` handling, and
    /// byte-offset row seeks must not assume one physical line per row.
    /// In-memory only (not part of the persisted layout format): the durable
    /// switch is the `newlines_in_values` read option captured at attach.
    pub has_quoted_newlines: bool,
}

/// Incremental page-map builder: `feed()` file chunks in order, then
/// `finish()`. Produces the same layout as [`PageMap::build`] over the
/// concatenated bytes (pinned by equivalence tests) without ever holding the
/// file in memory (ADR-003, bb-xn0.2).
pub struct PageMapBuilder {
    skip_first: bool,
    page_size: usize,
    quote_aware: bool,
    /// Absolute offset of the next byte to be fed.
    offset: u64,
    /// Absolute offset where the current (unterminated) line starts.
    line_start: u64,
    /// Whether every byte of the current line seen so far is one the format's
    /// parser ignores (see [`is_ignorable_line_byte`]).
    current_line_blank: bool,
    /// Which format's skipped-line rule applies: CSV when `quote_aware`.
    line_format: LineOrientedFormat,
    /// CSV field delimiter — quote state is field-start-aware, so the scanner
    /// must know where fields begin. Ignored when `quote_aware` is false.
    delimiter: u8,
    /// CSV quote state (see [`QuoteMode`]).
    mode: QuoteMode,
    /// Absolute offset where the current field begins (delimiter/newline + 1).
    field_start: u64,
    /// Absolute offset of the quote that entered [`QuoteMode::QuoteClose`].
    last_quote: u64,
    has_quoted_newlines: bool,
    row_count: u32,
    page_start: u64,
    pages: Vec<PageGroup>,
}

/// CSV quote-scanner state. Matches csv-core semantics: a quote only opens a
/// quoted section when it is the FIRST byte of a field; anywhere else it is
/// literal content. Inside a quoted section, `""` is an escaped quote.
/// Blind parity toggling (the previous implementation) miscounted rows on
/// bare mid-field quotes like `5" nail` — and, worse, could invert state so a
/// real quoted newline was counted as a row boundary, persisting a layout
/// whose byte offsets point at the wrong rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuoteMode {
    /// At the first byte of a field.
    FieldStart,
    /// Inside an unquoted field — quotes are literal.
    Unquoted,
    /// Inside a quoted section — newlines are content.
    Quoted,
    /// Just saw a quote while `Quoted`: either the close quote or the first
    /// half of an escaped `""` pair.
    QuoteClose,
}

impl PageMapBuilder {
    pub fn new(skip_first_line: bool, page_size: usize, quote_aware: bool, delimiter: u8) -> Self {
        Self {
            skip_first: skip_first_line,
            page_size,
            quote_aware,
            offset: 0,
            line_start: 0,
            current_line_blank: true,
            line_format: if quote_aware {
                LineOrientedFormat::Csv
            } else {
                LineOrientedFormat::JsonLines
            },
            delimiter,
            mode: QuoteMode::FieldStart,
            field_start: 0,
            last_quote: 0,
            has_quoted_newlines: false,
            row_count: 0,
            page_start: 0,
            pages: vec![PageGroup {
                physical_start: 0,
                row_begin: 0,
            }],
        }
    }

    /// Mark the current line non-blank if `segment` has any byte the
    /// format's parser would turn into a record.
    fn update_blankness(&mut self, segment: &[u8]) {
        let format = self.line_format;
        if self.current_line_blank && segment.iter().any(|&b| !is_ignorable_line_byte(b, format)) {
            self.current_line_blank = false;
        }
    }

    /// Process the next chunk of file bytes.
    pub fn feed(&mut self, chunk: &[u8]) {
        let base = self.offset;
        // Start (within chunk) of bytes not yet examined for blankness.
        let mut seg_start = 0usize;

        // SIMD-accelerated scan; quote-aware mode also needs delimiter events
        // to know where fields start.
        let events: Box<dyn Iterator<Item = usize>> = if self.quote_aware {
            Box::new(memchr::memchr3_iter(b'\n', b'"', self.delimiter, chunk))
        } else {
            Box::new(memchr::memchr_iter(b'\n', chunk))
        };

        for i in events {
            let abs = base + i as u64;
            let byte = chunk[i];

            if byte == b'"' && self.quote_aware {
                // The quote itself is non-whitespace.
                self.update_blankness(&chunk[seg_start..=i]);
                seg_start = i + 1;
                self.mode = match self.mode {
                    // Only a quote at the field's first byte opens quoting;
                    // content before it makes it literal.
                    QuoteMode::FieldStart if abs == self.field_start => QuoteMode::Quoted,
                    QuoteMode::FieldStart | QuoteMode::Unquoted => QuoteMode::Unquoted,
                    QuoteMode::Quoted => {
                        self.last_quote = abs;
                        QuoteMode::QuoteClose
                    }
                    // Adjacent second quote = escaped "" pair, still quoted;
                    // otherwise the earlier quote closed the section.
                    QuoteMode::QuoteClose if abs == self.last_quote + 1 => QuoteMode::Quoted,
                    QuoteMode::QuoteClose => QuoteMode::Unquoted,
                };
                continue;
            }

            if byte == self.delimiter && byte != b'\n' {
                self.update_blankness(&chunk[seg_start..=i]);
                seg_start = i + 1;
                if self.mode != QuoteMode::Quoted {
                    self.mode = QuoteMode::FieldStart;
                    self.field_start = abs + 1;
                }
                continue;
            }

            // Newline
            if self.mode == QuoteMode::Quoted {
                self.has_quoted_newlines = true;
                continue;
            }
            self.update_blankness(&chunk[seg_start..i]);
            seg_start = i + 1;
            self.mode = QuoteMode::FieldStart;
            self.field_start = abs + 1;

            if self.skip_first {
                self.skip_first = false;
                // Adjust page start past the header
                self.page_start = abs + 1;
                self.pages[0].physical_start = self.page_start;
                self.line_start = abs + 1;
                self.current_line_blank = true;
                continue;
            }

            // Lines the parser skips produce no logical row, so they are not
            // counted here either — row offsets must align with logical row
            // numbers. CSV skips only empty lines; JSONL skips whitespace-only
            // ones (see [`is_ignorable_line_byte`]).
            let is_blank = self.current_line_blank;
            self.line_start = abs + 1;
            self.current_line_blank = true;
            if is_blank {
                continue;
            }
            self.row_count += 1;

            let page_bytes = (abs + 1 - self.page_start) as usize;
            if page_bytes >= self.page_size {
                self.page_start = abs + 1;
                self.pages.push(PageGroup {
                    physical_start: self.page_start,
                    row_begin: self.row_count,
                });
            }
        }

        if seg_start < chunk.len() {
            self.update_blankness(&chunk[seg_start..]);
        }
        self.offset = base + chunk.len() as u64;
    }

    /// Complete the layout. Returns `None` for empty files or files with no
    /// data rows, matching [`PageMap::build`].
    pub fn finish(mut self, column_stats: Vec<ColumnStats>) -> Option<PageMap> {
        if self.offset == 0 {
            return None;
        }

        // Handle final line without newline (skipping blank trailing content)
        if self.line_start < self.offset && !self.skip_first && !self.current_line_blank {
            self.row_count += 1;
        }

        if self.row_count == 0 {
            return None;
        }

        // Small files get a single implicit page covering the whole file.
        if self.offset as usize <= self.page_size {
            self.pages.truncate(1);
        }

        Some(PageMap {
            total_rows: self.row_count as u64,
            file_size: self.offset,
            pages: self.pages,
            column_stats,
            has_quoted_newlines: self.has_quoted_newlines,
        })
    }
}

impl PageMap {
    /// Build a layout by scanning file bytes for newlines.
    ///
    /// Always returns `Some` — even small files get a layout so column stats are always stored.
    /// For files smaller than `page_size`, a single implicit page covers the whole file.
    ///
    /// # Arguments
    /// * `bytes` - The full file content
    /// * `skip_first_line` - Whether to skip the first line (e.g., CSV header)
    /// * `page_size` - Target page size in bytes (use `DEFAULT_PAGE_SIZE`)
    /// * `column_stats` - Pre-computed per-column statistics to embed in the layout
    /// * `quote_aware` - CSV semantics: treat newlines inside double-quoted
    ///   values as part of the record, so row counts match the parser's
    ///   LOGICAL rows, and skip only truly empty lines (csv-core treats a
    ///   whitespace-only line as a record). Quote state is field-start-aware
    ///   (matching csv-core): a quote only opens quoting as a field's first
    ///   byte, and `""` escapes inside. Pass false for JSONL, which skips
    ///   whitespace-only lines.
    /// * `delimiter` - CSV field delimiter (ignored when `quote_aware` is false).
    pub fn build(
        bytes: &[u8],
        skip_first_line: bool,
        page_size: usize,
        column_stats: Vec<ColumnStats>,
        quote_aware: bool,
        delimiter: u8,
    ) -> Option<PageMap> {
        // Single implementation: delegate to the incremental builder so the
        // whole-buffer and streaming paths can never diverge.
        let mut builder = PageMapBuilder::new(skip_first_line, page_size, quote_aware, delimiter);
        builder.feed(bytes);
        builder.finish(column_stats)
    }

    /// Serialize to binary format.
    pub fn serialize(&self) -> Result<Bytes, BundlebaseError> {
        let page_count = self.pages.len();
        let pages_size = page_count * 12;
        // stats_offset points to the byte immediately after the page entries
        let stats_offset = (HEADER_SIZE + pages_size) as u64;
        let stats_blob = postcard::to_stdvec(&self.column_stats).map_err(|e| {
            BundlebaseError::from(format!("Failed to serialize column stats: {}", e))
        })?;

        let mut buffer = Vec::with_capacity(HEADER_SIZE + pages_size + stats_blob.len());

        buffer.extend_from_slice(MAGIC_BYTES);
        buffer.push(VERSION);
        buffer.extend_from_slice(&self.total_rows.to_le_bytes());
        buffer.extend_from_slice(&self.file_size.to_le_bytes());
        buffer.extend_from_slice(&(page_count as u32).to_le_bytes());
        buffer.extend_from_slice(&stats_offset.to_le_bytes());

        for page in &self.pages {
            buffer.extend_from_slice(&page.physical_start.to_le_bytes());
            buffer.extend_from_slice(&page.row_begin.to_le_bytes());
        }

        buffer.extend_from_slice(&stats_blob);

        Ok(Bytes::from(buffer))
    }

    /// Deserialize from binary format.
    pub fn deserialize(bytes: &[u8]) -> Result<PageMap, BundlebaseError> {
        if bytes.len() < HEADER_SIZE {
            return Err("Invalid layout file: too short".into());
        }

        if &bytes[0..8] != MAGIC_BYTES {
            return Err("Invalid layout file: bad magic bytes".into());
        }

        let version = bytes[8];
        if version != VERSION {
            return Err(format!("Unsupported layout version: {}", version).into());
        }

        let total_rows = u64::from_le_bytes(
            bytes[9..17]
                .try_into()
                .map_err(|_| BundlebaseError::from("Invalid layout file: bad total_rows"))?,
        );

        let file_size = u64::from_le_bytes(
            bytes[17..25]
                .try_into()
                .map_err(|_| BundlebaseError::from("Invalid layout file: bad file_size"))?,
        );

        let page_count = u32::from_le_bytes(
            bytes[25..29]
                .try_into()
                .map_err(|_| BundlebaseError::from("Invalid layout file: bad page_count"))?,
        ) as usize;

        let stats_offset = u64::from_le_bytes(
            bytes[29..37]
                .try_into()
                .map_err(|_| BundlebaseError::from("Invalid layout file: bad stats_offset"))?,
        ) as usize;

        let pages_end = HEADER_SIZE + page_count * 12;
        if bytes.len() < pages_end {
            return Err(format!(
                "Invalid layout file: expected {} bytes, got {}",
                pages_end,
                bytes.len()
            )
            .into());
        }

        let mut pages = Vec::with_capacity(page_count);
        for i in 0..page_count {
            let offset = HEADER_SIZE + i * 12;
            let physical_start = u64::from_le_bytes(
                bytes[offset..offset + 8]
                    .try_into()
                    .map_err(|_| BundlebaseError::from("Invalid layout: bad physical_start"))?,
            );
            let row_begin = u32::from_le_bytes(
                bytes[offset + 8..offset + 12]
                    .try_into()
                    .map_err(|_| BundlebaseError::from("Invalid layout: bad row_begin"))?,
            );
            pages.push(PageGroup {
                physical_start,
                row_begin,
            });
        }

        // Parse column stats from the postcard blob if present.
        // Decode errors are propagated — a corrupt sidecar should surface as
        // an explicit error, not silently-empty stats that disable filter
        // pruning.
        let column_stats = if stats_offset < bytes.len() {
            postcard::from_bytes(&bytes[stats_offset..]).map_err(|e| {
                BundlebaseError::from(format!("Failed to decode column stats: {}", e))
            })?
        } else {
            Vec::new()
        };

        Ok(PageMap {
            total_rows,
            file_size,
            pages,
            has_quoted_newlines: false,
            column_stats,
        })
    }

    /// Load a layout from a file.
    pub async fn load(file: &ObjectStoreFile) -> Result<PageMap, BundlebaseError> {
        let mut stream = file.read_existing().await?;
        let mut buffer = Vec::new();
        while let Some(chunk_result) = stream.next().await {
            let chunk = chunk_result?;
            buffer.extend_from_slice(&chunk);
        }
        Self::deserialize(&buffer)
    }

    /// Find which page contains the given logical row number.
    /// Returns the page index, or None if the row is out of range.
    pub fn find_page(&self, row_number: u32) -> Option<usize> {
        if row_number as u64 >= self.total_rows {
            return None;
        }
        // Binary search: find the last page where row_begin <= row_number
        match self
            .pages
            .binary_search_by_key(&row_number, |p| p.row_begin)
        {
            Ok(idx) => Some(idx),
            Err(idx) => {
                if idx == 0 {
                    None
                } else {
                    Some(idx - 1)
                }
            }
        }
    }

    /// Get the byte range for a page (start..end).
    /// The end is derived from the next page's start, or file_size for the last page.
    pub fn page_byte_range(&self, page_idx: usize) -> (u64, u64) {
        let start = self.pages[page_idx].physical_start;
        let end = if page_idx + 1 < self.pages.len() {
            self.pages[page_idx + 1].physical_start
        } else {
            self.file_size
        };
        (start, end)
    }

    /// Get the row range for a page (begin..end).
    /// The end is derived from the next page's row_begin, or total_rows for the last page.
    pub fn page_row_range(&self, page_idx: usize) -> (u32, u32) {
        let begin = self.pages[page_idx].row_begin;
        let end = if page_idx + 1 < self.pages.len() {
            self.pages[page_idx + 1].row_begin
        } else {
            self.total_rows as u32
        };
        (begin, end)
    }
}

/// Resolve logical row numbers to physical byte offsets in a line-oriented file.
///
/// Uses the layout file (if available and cached) to minimize I/O by reading
/// only the relevant pages. For small files without a layout, reads the full file.
///
/// Returns byte offsets corresponding to each input row number, sorted.
pub async fn resolve_row_numbers_to_byte_offsets(
    data_file: &ObjectStoreFile,
    layout_file: Option<&ObjectStoreFile>,
    row_numbers: &[u32],
    format: LineOrientedFormat,
) -> Result<Vec<u64>, BundlebaseError> {
    if row_numbers.is_empty() {
        return Ok(Vec::new());
    }

    let store = data_file.store();
    let path = data_file.store_path().clone();

    match layout_file {
        Some(lf) => {
            let layout = load_layout_cached(lf).await?;
            resolve_with_layout(&store, &path, &layout, row_numbers, format).await
        }
        None => resolve_without_layout(&store, &path, row_numbers, format).await,
    }
}

/// Resolve row numbers using a layout to read only the relevant pages.
async fn resolve_with_layout(
    store: &Arc<dyn ObjectStore>,
    path: &object_store::path::Path,
    layout: &PageMap,
    row_numbers: &[u32],
    format: LineOrientedFormat,
) -> Result<Vec<u64>, BundlebaseError> {
    // Group row numbers by page
    let mut pages_to_rows: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    for &row_num in row_numbers {
        if let Some(page_idx) = layout.find_page(row_num) {
            pages_to_rows.entry(page_idx).or_default().push(row_num);
        } else {
            return Err(format!(
                "Row number {} out of range (file has {} rows)",
                row_num, layout.total_rows
            )
            .into());
        }
    }

    let mut result: Vec<u64> = Vec::with_capacity(row_numbers.len());

    for (page_idx, mut target_rows) in pages_to_rows {
        target_rows.sort();
        let (page_start, page_end) = layout.page_byte_range(page_idx);
        let page_row_begin = layout.pages[page_idx].row_begin;

        // Read page bytes
        let range = GetRange::Bounded(page_start..page_end);
        let options = GetOptions {
            range: Some(range),
            ..Default::default()
        };
        let get_result = store.get_opts(path, options).await?;
        let bytes = get_result.bytes().await?;

        // Scan newlines to build row-offset map within this page
        let offsets =
            scan_newline_offsets(&bytes, page_start, page_row_begin, &target_rows, format);
        result.extend(offsets);
    }

    result.sort();
    Ok(result)
}

/// Resolve row numbers by reading the entire file (for small files without a layout).
async fn resolve_without_layout(
    store: &Arc<dyn ObjectStore>,
    path: &object_store::path::Path,
    row_numbers: &[u32],
    format: LineOrientedFormat,
) -> Result<Vec<u64>, BundlebaseError> {
    let get_result = store.get_opts(path, GetOptions::default()).await?;
    let bytes = get_result.bytes().await?;

    let mut sorted_targets: Vec<u32> = row_numbers.to_vec();
    sorted_targets.sort();

    // Find the data start (CSV has a header line to skip)
    let data_start = if format == LineOrientedFormat::Csv {
        match bytes.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1) as u64,
            None => return Err("File has no newlines but skip_header was requested".into()),
        }
    } else {
        0
    };

    let offsets = scan_newline_offsets(
        &bytes[data_start as usize..],
        data_start,
        0,
        &sorted_targets,
        format,
    );
    Ok(offsets)
}

/// Whether `b` is a byte that, on its own, leaves a line ignored by `format`'s
/// parser. csv-core skips only truly EMPTY lines — the `\r` left by a CRLF
/// terminator counts as empty, but a whitespace-only line is a real record.
/// The JSONL readers skip any whitespace-only line.
fn is_ignorable_line_byte(b: u8, format: LineOrientedFormat) -> bool {
    match format {
        LineOrientedFormat::Csv => b == b'\r',
        LineOrientedFormat::JsonLines => b.is_ascii_whitespace(),
    }
}

/// Whether `line` (without its `\n`) produces no row in `format`'s parser.
pub(crate) fn is_skipped_line(line: &[u8], format: LineOrientedFormat) -> bool {
    line.iter().all(|&b| is_ignorable_line_byte(b, format))
}

/// Scan bytes for newlines and return byte offsets for the requested row numbers.
///
/// Lines the format's parser skips (see [`is_skipped_line`]) are skipped —
/// logical row numbers come from the parsed stream, which never emits rows
/// for them, so byte offsets must align with the remaining lines only.
///
/// `bytes` is the content to scan.
/// `base_offset` is the absolute byte offset of `bytes[0]` in the file.
/// `base_row` is the logical row number of the first row in `bytes`.
/// `target_rows` must be sorted and all >= `base_row`.
fn scan_newline_offsets(
    bytes: &[u8],
    base_offset: u64,
    base_row: u32,
    target_rows: &[u32],
    format: LineOrientedFormat,
) -> Vec<u64> {
    if target_rows.is_empty() {
        return Vec::new();
    }

    let mut result = Vec::with_capacity(target_rows.len());
    let mut current_row = base_row;
    let mut target_idx = 0;
    let mut line_start: usize = 0;

    for nl in memchr::memchr_iter(b'\n', bytes) {
        if !is_skipped_line(&bytes[line_start..nl], format) {
            if target_rows[target_idx] == current_row {
                result.push(base_offset + line_start as u64);
                target_idx += 1;
                if target_idx >= target_rows.len() {
                    return result;
                }
            }
            current_row += 1;
        }
        line_start = nl + 1;
    }

    // Final line without a trailing newline
    if line_start < bytes.len()
        && !is_skipped_line(&bytes[line_start..], format)
        && target_rows[target_idx] == current_row
    {
        result.push(base_offset + line_start as u64);
    }

    result
}

/// Row/byte statistics for a line-oriented file.
///
/// Uses the attach-time layout when there is one: its `total_rows` is exact
/// (logical rows, header excluded) and its `file_size` is the data file's, so
/// the data file is never read. Without a layout (small files, CSV with
/// `newlines_in_values`) it streams the file through [`LogicalLineCounter`] —
/// O(1) memory.
pub(crate) async fn line_oriented_statistics(
    store: &Arc<dyn ObjectStore>,
    path: &object_store::path::Path,
    layout_file: Option<&ObjectStoreFile>,
    format: LineOrientedFormat,
    delimiter: u8,
) -> Result<datafusion::common::Statistics, BundlebaseError> {
    use datafusion::common::Statistics;
    use datafusion::common::stats::Precision;

    if let Some(lf) = layout_file {
        let layout = load_layout_cached(lf).await?;
        return Ok(Statistics {
            num_rows: Precision::Exact(layout.total_rows as usize),
            total_byte_size: Precision::Exact(layout.file_size as usize),
            ..Default::default()
        });
    }

    let is_csv = format == LineOrientedFormat::Csv;
    let mut stream = store
        .get_opts(path, GetOptions::default())
        .await?
        .into_stream();
    let mut counter = LogicalLineCounter::new(is_csv, delimiter);
    let mut file_size: usize = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Box::new(e) as BundlebaseError)?;
        counter.update(&chunk);
        file_size += chunk.len();
    }

    let lines = counter.finish();
    // The first logical CSV line is the header.
    let num_rows = if is_csv {
        lines.saturating_sub(1)
    } else {
        lines
    };
    Ok(Statistics {
        num_rows: Precision::Exact(num_rows),
        total_byte_size: Precision::Exact(file_size),
        ..Default::default()
    })
}

/// Pass 1 of layout building for a line-oriented file: stream it through a
/// [`PageMapBuilder`] (CSV: header skipped, quote-aware) — the file is never
/// buffered whole (bb-xn0.2, ADR-003). Returns `None` for a file with no rows.
/// The result carries no column stats yet.
pub(crate) async fn scan_page_map(
    store: &Arc<dyn ObjectStore>,
    path: &object_store::path::Path,
    format: LineOrientedFormat,
    delimiter: u8,
) -> Result<Option<PageMap>, BundlebaseError> {
    let is_csv = format == LineOrientedFormat::Csv;
    let mut stream = store
        .get_opts(path, GetOptions::default())
        .await?
        .into_stream();
    let mut builder = PageMapBuilder::new(is_csv, DEFAULT_PAGE_SIZE, is_csv, delimiter);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Box::new(e) as BundlebaseError)?;
        builder.feed(&chunk);
    }
    Ok(builder.finish(vec![]))
}

/// Serialize `layout` and write it to `data_dir` as a block layout file.
pub(crate) async fn write_layout(
    layout: &PageMap,
    data_dir: &dyn IOReadWriteDir,
) -> Result<Box<dyn IOReadFile>, BundlebaseError> {
    let index_bytes = layout.serialize()?;
    let data_stream = Box::pin(futures::stream::once(async move {
        Ok::<_, std::io::Error>(index_bytes)
    }));
    let address = bundlebase_common::ContentAddress::with_sub_type(
        bundlebase_common::ContentCategory::Block,
        "layout",
        bundlebase_common::ContentFormat::Pagemap,
    )?;
    let result = data_dir.write_stream(data_stream, &address).await?;
    Ok(result.file)
}

/// Streaming counter of logical lines, for chunk-at-a-time row counting with
/// O(1) memory. It wraps a [`PageMapBuilder`], so its counts always equal the
/// layout's `total_rows`: lines the parser skips are not counted (CSV: empty
/// lines only; JSONL: whitespace-only lines). With `quote_aware` set (CSV),
/// newlines inside double-quoted values are in-record rather than line
/// boundaries, using the builder's field-start-aware quote state machine
/// ([`QuoteMode`]), which matches csv-core including `""` escapes.
pub(crate) struct LogicalLineCounter {
    builder: PageMapBuilder,
}

impl LogicalLineCounter {
    /// `delimiter` is only consulted when `quote_aware` — the counter shares
    /// the field-start-aware quote scanner with [`PageMapBuilder`] so counts
    /// can never disagree with the layout's row numbering.
    pub(crate) fn new(quote_aware: bool, delimiter: u8) -> Self {
        Self {
            // usize::MAX page size: no page tracking, just row counting.
            builder: PageMapBuilder::new(false, usize::MAX, quote_aware, delimiter),
        }
    }

    pub(crate) fn update(&mut self, chunk: &[u8]) {
        self.builder.feed(chunk);
    }

    /// Total logical lines seen; a final line without a trailing newline counts.
    pub(crate) fn finish(self) -> usize {
        self.builder
            .finish(vec![])
            .map(|pm| pm.total_rows as usize)
            .unwrap_or(0)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    // ── PageMapBuilder equivalence (bb-xn0.2) ──────────────────────────
    //
    // The incremental builder must produce byte-for-byte the same layout as
    // the whole-buffer PageMap::build for every chunking of the input.

    fn assert_builder_equivalent(
        bytes: &[u8],
        skip_first_line: bool,
        page_size: usize,
        quote_aware: bool,
        chunk_size: usize,
    ) {
        let expected = PageMap::build(bytes, skip_first_line, page_size, vec![], quote_aware, b',');

        let mut builder = PageMapBuilder::new(skip_first_line, page_size, quote_aware, b',');
        for chunk in bytes.chunks(chunk_size.max(1)) {
            builder.feed(chunk);
        }
        let actual = builder.finish(vec![]);

        match (&expected, &actual) {
            (None, None) => {}
            (Some(e), Some(a)) => {
                assert_eq!(
                    e.total_rows, a.total_rows,
                    "total_rows (chunk={chunk_size})"
                );
                assert_eq!(e.file_size, a.file_size, "file_size (chunk={chunk_size})");
                assert_eq!(e.pages, a.pages, "pages (chunk={chunk_size})");
                assert_eq!(
                    e.has_quoted_newlines, a.has_quoted_newlines,
                    "has_quoted_newlines (chunk={chunk_size})"
                );
            }
            _ => panic!(
                "build/builder disagree on Some/None (chunk={chunk_size}): {expected:?} vs {actual:?}"
            ),
        }
    }

    fn assert_equivalent_all_chunkings(
        bytes: &[u8],
        skip_first_line: bool,
        page_size: usize,
        quote_aware: bool,
    ) {
        for chunk_size in [1, 2, 3, 7, 64, 1024, usize::MAX] {
            let chunk_size = chunk_size.min(bytes.len().max(1));
            assert_builder_equivalent(bytes, skip_first_line, page_size, quote_aware, chunk_size);
        }
    }

    // ── CSV quote semantics (field-start aware, matches csv-core) ─────

    fn csv_rows(content: &str) -> (u64, bool) {
        let mut b = PageMapBuilder::new(true, DEFAULT_PAGE_SIZE, true, b',');
        b.feed(content.as_bytes());
        let pm = b.finish(vec![]).expect("layout");
        (pm.total_rows, pm.has_quoted_newlines)
    }

    /// A bare quote mid-field (`5" nail`) is literal per CSV semantics —
    /// it must not open a quoted section and swallow following newlines.
    /// Wrong parity here produced COUNT(*)=1 for a 2-row file (review P1).
    #[test]
    fn test_csv_bare_midfield_quote_is_literal() {
        let (rows, quoted_nl) = csv_rows("id,size\n1,5\" nail\n2,3cm\n");
        assert_eq!(rows, 2, "bare mid-field quote must not hide rows");
        assert!(!quoted_nl);
    }

    /// Doubled quotes inside a quoted field are escapes, not close+open.
    #[test]
    fn test_csv_escaped_quotes() {
        let (rows, quoted_nl) = csv_rows("a,b\n1,\"say \"\"hi\"\"\"\n2,x\n");
        assert_eq!(rows, 2);
        assert!(!quoted_nl);
    }

    /// Bytes after a closing quote (lenient CSV) don't re-enter quoted state.
    #[test]
    fn test_csv_garbage_after_closing_quote() {
        let (rows, quoted_nl) = csv_rows("a,b\n1,\"q\"x,y\n2,z\n");
        assert_eq!(rows, 2);
        assert!(!quoted_nl);
    }

    /// A stray literal quote earlier in the file must not invert parity for a
    /// later REAL quoted newline — that would persist a wrong layout.
    #[test]
    fn test_csv_stray_quote_then_real_quoted_newline() {
        let (rows, quoted_nl) = csv_rows("a,b\n1,5\" x\n2,\"l1\nl2\"\n3,y\n");
        assert_eq!(rows, 3, "quoted newline row must count once");
        assert!(quoted_nl, "real quoted newline must be detected");
    }

    /// Quote opening a field right after the delimiter is a quoted field;
    /// leading content makes it literal.
    #[test]
    fn test_csv_quote_only_special_at_field_start() {
        let (rows, quoted_nl) = csv_rows("a,b\n1,\"x\ny\"\n2,z\n");
        assert_eq!(rows, 2);
        assert!(quoted_nl);
        let (rows2, quoted_nl2) = csv_rows("a,b\n1, \"x\ny\"\n2,z\n");
        assert_eq!(rows2, 3, "non-field-start quote is literal");
        assert!(!quoted_nl2);
    }

    /// Escaped quote split across a chunk boundary keeps quoted state.
    #[test]
    fn test_csv_escaped_quote_across_chunks() {
        let content = "a,b\n1,\"x\"\"y\nz\"\n2,w\n";
        for chunk_size in 1..=content.len() {
            let mut b = PageMapBuilder::new(true, DEFAULT_PAGE_SIZE, true, b',');
            for chunk in content.as_bytes().chunks(chunk_size) {
                b.feed(chunk);
            }
            let pm = b.finish(vec![]).expect("layout");
            assert_eq!(pm.total_rows, 2, "chunk_size={chunk_size}");
            assert!(pm.has_quoted_newlines, "chunk_size={chunk_size}");
        }
    }

    /// TSV: quote semantics follow the configured delimiter.
    #[test]
    fn test_tsv_quoted_field_after_tab() {
        let mut b = PageMapBuilder::new(true, DEFAULT_PAGE_SIZE, true, b'\t');
        b.feed(b"a\tb\n1\t\"x\ny\"\n2\tz\n");
        let pm = b.finish(vec![]).expect("layout");
        assert_eq!(pm.total_rows, 2);
        assert!(pm.has_quoted_newlines);
    }

    #[test]
    fn test_builder_equivalent_jsonl_basic() {
        let mut content = String::new();
        for i in 0..500 {
            content.push_str(&format!("{{\"id\": {}, \"name\": \"row{}\"}}\n", i, i));
        }
        assert_equivalent_all_chunkings(content.as_bytes(), false, 1024, false);
    }

    #[test]
    fn test_builder_equivalent_csv_with_header() {
        let mut content = String::from("id,name\n");
        for i in 0..500 {
            content.push_str(&format!("{},row{}\n", i, i));
        }
        assert_equivalent_all_chunkings(content.as_bytes(), true, 1024, true);
    }

    #[test]
    fn test_builder_equivalent_blank_lines_and_no_trailing_newline() {
        let content = "a,b\n1,2\n\n   \n3,4\n\t\n5,6";
        assert_equivalent_all_chunkings(content.as_bytes(), true, 8, true);
        assert_equivalent_all_chunkings(content.as_bytes(), false, 8, false);
    }

    #[test]
    fn test_builder_equivalent_quoted_newlines() {
        let content = "id,note\n1,\"line one\nline two\"\n2,plain\n";
        assert_equivalent_all_chunkings(content.as_bytes(), true, 16, true);
        // Not quote-aware: the embedded newline counts as a row boundary
        assert_equivalent_all_chunkings(content.as_bytes(), true, 16, false);
    }

    #[test]
    fn test_builder_equivalent_empty_and_whitespace_only() {
        assert_equivalent_all_chunkings(b"", false, 1024, false);
        assert_equivalent_all_chunkings(b"   \n\t\n  ", false, 1024, false);
        assert_equivalent_all_chunkings(b"header\n", true, 1024, true);
    }

    #[test]
    fn test_builder_equivalent_small_file_single_page() {
        // File smaller than page_size — single implicit page
        let content = "x\n1\n2\n3\n";
        assert_equivalent_all_chunkings(content.as_bytes(), true, 1 << 20, true);
    }

    use super::*;

    #[test]
    fn test_build_empty_file() {
        let result = PageMap::build(b"", false, DEFAULT_PAGE_SIZE, vec![], false, b',');
        assert!(result.is_none());
    }

    #[test]
    fn test_build_file_smaller_than_page_size() {
        // Small files still get a layout (for column stats), just with one page.
        let data = b"row1\nrow2\n";
        let result = PageMap::build(data, false, DEFAULT_PAGE_SIZE, vec![], false, b',').unwrap();
        assert_eq!(result.total_rows, 2);
        assert_eq!(result.pages.len(), 1, "Single page for small files");
    }

    #[test]
    fn test_build_with_small_page_size() {
        // Use a tiny page size to test page splitting
        let data = b"row1\nrow2\nrow3\nrow4\nrow5\nrow6\n";
        let result = PageMap::build(data, false, 10, vec![], false, b',').unwrap();

        assert_eq!(result.total_rows, 6);
        assert_eq!(result.file_size, data.len() as u64);
        assert!(
            result.pages.len() >= 2,
            "Should have multiple pages with 10-byte page size"
        );

        // First page always starts at 0
        assert_eq!(result.pages[0].physical_start, 0);
        assert_eq!(result.pages[0].row_begin, 0);
    }

    #[test]
    fn test_build_with_header_skip() {
        let data = b"header\nrow1\nrow2\nrow3\n";
        let result = PageMap::build(data, true, 10, vec![], false, b',').unwrap();

        // Should have 3 data rows (header skipped)
        assert_eq!(result.total_rows, 3);
        // First page should start after the header
        assert_eq!(result.pages[0].physical_start, 7); // "header\n" is 7 bytes
    }

    #[test]
    fn test_build_header_only() {
        let data = b"header\n";
        let result = PageMap::build(data, true, DEFAULT_PAGE_SIZE, vec![], false, b',');
        assert!(result.is_none(), "No rows after skipping header");
    }

    #[test]
    fn test_build_no_trailing_newline() {
        let data = b"row1\nrow2\nrow3";
        // Use small page to force layout creation
        let result = PageMap::build(data, false, 5, vec![], false, b',').unwrap();
        assert_eq!(result.total_rows, 3); // row3 counted even without \n
    }

    #[test]
    fn test_build_single_large_row() {
        // One row larger than page size
        let data = vec![b'x'; 20];
        let mut data_with_newline = data.clone();
        data_with_newline.push(b'\n');
        // Add another row to make file bigger than page size
        data_with_newline.extend_from_slice(&[b'y'; 20]);
        data_with_newline.push(b'\n');

        let result = PageMap::build(&data_with_newline, false, 10, vec![], false, b',').unwrap();
        assert_eq!(result.total_rows, 2);
        // Large row gets its own page
        assert!(!result.pages.is_empty());
    }

    #[test]
    fn test_serialize_deserialize_roundtrip() {
        let stats = ColumnStats {
            null_count: 5,
            min: Some(StatValue::Float64(1.0)),
            max: Some(StatValue::Float64(99.0)),
            top_values: vec![("foo".to_string(), 10), ("bar".to_string(), 7)],
            is_all_numeric: true,
            is_strictly_increasing: false,
            is_strictly_decreasing: false,
            distinct_count: 42,
            page_stats: vec![
                PageStats {
                    min: Some(StatValue::Float64(1.0)),
                    max: Some(StatValue::Float64(50.0)),
                    distinct_count: 20,
                    bloom_filter: None,
                },
                PageStats {
                    min: Some(StatValue::Float64(51.0)),
                    max: Some(StatValue::Float64(99.0)),
                    distinct_count: 22,
                    bloom_filter: None,
                },
            ],
            ..Default::default()
        };
        let layout = PageMap {
            total_rows: 100,
            file_size: 50000,
            pages: vec![
                PageGroup {
                    physical_start: 0,
                    row_begin: 0,
                },
                PageGroup {
                    physical_start: 25000,
                    row_begin: 50,
                },
            ],
            column_stats: vec![stats],
            has_quoted_newlines: false,
        };

        let bytes = layout.serialize().expect("serialize should succeed");
        let loaded = PageMap::deserialize(&bytes).unwrap();

        assert_eq!(loaded.total_rows, 100);
        assert_eq!(loaded.file_size, 50000);
        assert_eq!(loaded.pages.len(), 2);
        assert_eq!(loaded.pages[0], layout.pages[0]);
        assert_eq!(loaded.pages[1], layout.pages[1]);
        assert_eq!(loaded.column_stats.len(), 1);
        assert_eq!(loaded.column_stats[0].null_count, 5);
        assert_eq!(loaded.column_stats[0].min, Some(StatValue::Float64(1.0)));
        assert_eq!(loaded.column_stats[0].top_values.len(), 2);
        assert!(loaded.column_stats[0].is_all_numeric);
        assert_eq!(loaded.column_stats[0].distinct_count, 42);
        assert_eq!(loaded.column_stats[0].page_stats.len(), 2);
        assert_eq!(
            loaded.column_stats[0].page_stats[0].min,
            Some(StatValue::Float64(1.0))
        );
        assert_eq!(
            loaded.column_stats[0].page_stats[0].max,
            Some(StatValue::Float64(50.0))
        );
        assert_eq!(
            loaded.column_stats[0].page_stats[1].min,
            Some(StatValue::Float64(51.0))
        );
        assert_eq!(
            loaded.column_stats[0].page_stats[1].max,
            Some(StatValue::Float64(99.0))
        );
    }

    #[test]
    fn test_deserialize_bad_magic() {
        // 37 bytes minimum for new header (old was 29, new adds 8 for stats_offset)
        let bytes = b"WRONGMAG\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
        let result = PageMap::deserialize(bytes);
        assert!(result.is_err());
    }

    #[test]
    fn test_deserialize_too_short() {
        let result = PageMap::deserialize(&[0u8; 10]);
        assert!(result.is_err());
    }

    #[test]
    fn test_find_page() {
        let layout = PageMap {
            total_rows: 300,
            file_size: 150000,
            pages: vec![
                PageGroup {
                    physical_start: 0,
                    row_begin: 0,
                },
                PageGroup {
                    physical_start: 50000,
                    row_begin: 100,
                },
                PageGroup {
                    physical_start: 100000,
                    row_begin: 200,
                },
            ],
            column_stats: vec![],
            has_quoted_newlines: false,
        };

        assert_eq!(layout.find_page(0), Some(0));
        assert_eq!(layout.find_page(50), Some(0));
        assert_eq!(layout.find_page(99), Some(0));
        assert_eq!(layout.find_page(100), Some(1));
        assert_eq!(layout.find_page(199), Some(1));
        assert_eq!(layout.find_page(200), Some(2));
        assert_eq!(layout.find_page(299), Some(2));
        assert_eq!(layout.find_page(300), None); // out of range
    }

    #[test]
    fn test_page_byte_range() {
        let layout = PageMap {
            total_rows: 300,
            file_size: 150000,
            pages: vec![
                PageGroup {
                    physical_start: 0,
                    row_begin: 0,
                },
                PageGroup {
                    physical_start: 50000,
                    row_begin: 100,
                },
                PageGroup {
                    physical_start: 100000,
                    row_begin: 200,
                },
            ],
            column_stats: vec![],
            has_quoted_newlines: false,
        };

        assert_eq!(layout.page_byte_range(0), (0, 50000));
        assert_eq!(layout.page_byte_range(1), (50000, 100000));
        assert_eq!(layout.page_byte_range(2), (100000, 150000)); // last page ends at file_size
    }

    #[test]
    fn test_page_row_range() {
        let layout = PageMap {
            total_rows: 300,
            file_size: 150000,
            pages: vec![
                PageGroup {
                    physical_start: 0,
                    row_begin: 0,
                },
                PageGroup {
                    physical_start: 50000,
                    row_begin: 100,
                },
                PageGroup {
                    physical_start: 100000,
                    row_begin: 200,
                },
            ],
            column_stats: vec![],
            has_quoted_newlines: false,
        };

        assert_eq!(layout.page_row_range(0), (0, 100));
        assert_eq!(layout.page_row_range(1), (100, 200));
        assert_eq!(layout.page_row_range(2), (200, 300));
    }

    #[test]
    fn test_build_and_find_consistency() {
        // Build a layout and verify find_page works for all rows
        let mut data = Vec::new();
        for i in 0..100 {
            data.extend_from_slice(format!("row_{:04}\n", i).as_bytes());
        }

        // Use 50-byte page size to get multiple pages
        let layout = PageMap::build(&data, false, 50, vec![], false, b',').unwrap();
        assert_eq!(layout.total_rows, 100);

        // Every row should map to a valid page
        for row in 0..100u32 {
            let page_idx = layout.find_page(row);
            assert!(page_idx.is_some(), "Row {} should have a page", row);

            let (row_begin, row_end) = layout.page_row_range(page_idx.unwrap());
            assert!(
                row >= row_begin && row < row_end,
                "Row {} should be in page range [{}, {})",
                row,
                row_begin,
                row_end
            );
        }
    }

    #[test]
    fn test_build_skips_blank_lines() {
        // Blank/whitespace-only lines produce no logical row in the parsers,
        // so they must not be counted as rows here either.
        let data = b"row1\n\nrow2\n   \nrow3\n";
        let result = PageMap::build(data, false, DEFAULT_PAGE_SIZE, vec![], false, b',').unwrap();
        assert_eq!(result.total_rows, 3);
    }

    #[test]
    fn test_build_skips_blank_final_line_without_newline() {
        let data = b"row1\nrow2\n   ";
        let result = PageMap::build(data, false, DEFAULT_PAGE_SIZE, vec![], false, b',').unwrap();
        assert_eq!(result.total_rows, 2);
    }

    #[test]
    fn test_scan_newline_offsets_skips_blank_lines() {
        // "row0\n" (0-4), "\n" (5), "row1\n" (6-10), "  \n" (11-13), "row2\n" (14-18)
        // Logical rows are the non-blank lines: starts at 0, 6, 14.
        let data = b"row0\n\nrow1\n  \nrow2\n";
        let offsets = scan_newline_offsets(data, 0, 0, &[0, 1, 2], LineOrientedFormat::JsonLines);
        assert_eq!(offsets, vec![0, 6, 14]);
    }

    // ── Skipped-line rule must match each format's parser ─────────────
    //
    // csv-core skips only truly EMPTY lines (a lone `\r` from CRLF counts as
    // empty); a whitespace-only line is a real record. JSONL readers skip
    // any whitespace-only line.

    #[test]
    fn test_csv_build_counts_whitespace_only_line_as_row() {
        let data = b"name\nalice\n   \n\nbob\n";
        let result = PageMap::build(data, true, DEFAULT_PAGE_SIZE, vec![], true, b',').unwrap();
        assert_eq!(
            result.total_rows, 3,
            "\"   \" is a record; only \"\" is skipped"
        );
    }

    #[test]
    fn test_csv_build_whitespace_final_line_without_newline_is_row() {
        let data = b"name\nalice\n  ";
        let result = PageMap::build(data, true, DEFAULT_PAGE_SIZE, vec![], true, b',').unwrap();
        assert_eq!(result.total_rows, 2);
    }

    #[test]
    fn test_csv_build_skips_crlf_empty_line() {
        let data = b"name\r\nalice\r\n\r\nbob\r\n";
        let result = PageMap::build(data, true, DEFAULT_PAGE_SIZE, vec![], true, b',').unwrap();
        assert_eq!(result.total_rows, 2);
    }

    #[test]
    fn test_csv_logical_line_counter_counts_whitespace_only_line() {
        let mut counter = LogicalLineCounter::new(true, b',');
        counter.update(b"a\n   \n\nb");
        assert_eq!(counter.finish(), 3);
    }

    #[test]
    fn test_csv_scan_newline_offsets_counts_whitespace_only_line() {
        // "alice\n" (0-5), "   \n" (6-9), "\n" (10), "bob\n" (11-14)
        let data = b"alice\n   \n\nbob\n";
        let offsets = scan_newline_offsets(data, 0, 0, &[0, 1, 2], LineOrientedFormat::Csv);
        assert_eq!(offsets, vec![0, 6, 11]);
    }

    #[test]
    fn test_logical_line_counter_skips_blank_lines() {
        let mut counter = LogicalLineCounter::new(false, b',');
        counter.update(b"row1\n\nrow2\n   \nrow3");
        assert_eq!(counter.finish(), 3);
    }

    #[test]
    fn test_logical_line_counter_trailing_newline() {
        let mut counter = LogicalLineCounter::new(false, b',');
        counter.update(b"row1\nrow2\n");
        assert_eq!(counter.finish(), 2);
    }

    #[test]
    fn test_logical_line_counter_quoted_newlines() {
        let mut counter = LogicalLineCounter::new(true, b',');
        counter.update(b"a,\"multi\nline\"\nb,\"x\"\n");
        assert_eq!(counter.finish(), 2);
    }

    #[test]
    fn test_logical_line_counter_quotes_split_across_chunks() {
        let mut counter = LogicalLineCounter::new(true, b',');
        counter.update(b"a,\"mul");
        counter.update(b"ti\nline\"\nb");
        counter.update(b",2\n");
        assert_eq!(counter.finish(), 2);
    }

    #[test]
    fn test_logical_line_counter_not_quote_aware() {
        // Without quote awareness, quoted newlines count as boundaries.
        let mut counter = LogicalLineCounter::new(false, b',');
        counter.update(b"a,\"multi\nline\"\n");
        assert_eq!(counter.finish(), 2);
    }

    #[test]
    fn test_scan_newline_offsets_basic() {
        // "row0\nrow1\nrow2\n"
        let data = b"row0\nrow1\nrow2\n";
        let offsets = scan_newline_offsets(data, 0, 0, &[0, 1, 2], LineOrientedFormat::JsonLines);
        assert_eq!(offsets, vec![0, 5, 10]);
    }

    #[test]
    fn test_scan_newline_offsets_subset() {
        let data = b"row0\nrow1\nrow2\nrow3\n";
        let offsets = scan_newline_offsets(data, 0, 0, &[1, 3], LineOrientedFormat::JsonLines);
        assert_eq!(offsets, vec![5, 15]);
    }

    #[test]
    fn test_scan_newline_offsets_with_base() {
        // Simulate reading a page starting at byte 100, row 10
        let data = b"row10\nrow11\nrow12\n";
        let offsets = scan_newline_offsets(data, 100, 10, &[10, 12], LineOrientedFormat::JsonLines);
        assert_eq!(offsets, vec![100, 112]);
    }

    #[test]
    fn test_scan_newline_offsets_empty_targets() {
        let data = b"row0\nrow1\n";
        let offsets = scan_newline_offsets(data, 0, 0, &[], LineOrientedFormat::JsonLines);
        assert!(offsets.is_empty());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod quote_aware_tests {
    use super::*;

    const QUOTED_CSV: &[u8] = b"id,name,description,value\n\
        1,Alice,\"This is a\nmulti-line description\",100\n\
        2,Bob,\"Simple description\",200\n\
        3,Carol,\"Another\nmulti-line\nentry here\",300\n";

    #[test]
    fn test_build_quote_aware_counts_logical_rows() {
        // bb-dvo.1: 6 physical data lines, 3 logical rows. The parsers number
        // rows logically, so the layout must too.
        let layout = PageMap::build(QUOTED_CSV, true, DEFAULT_PAGE_SIZE, vec![], true, b',')
            .expect("layout");
        assert_eq!(layout.total_rows, 3, "quoted newlines are not row breaks");
        assert!(
            layout.has_quoted_newlines,
            "the scan must detect quoted newlines"
        );
    }

    #[test]
    fn test_build_physical_mode_counts_physical_lines() {
        // Without quote awareness (JSONL mode) the same bytes count 6 rows —
        // this is the old CSV behavior that desynced RowIds.
        let layout = PageMap::build(QUOTED_CSV, true, DEFAULT_PAGE_SIZE, vec![], false, b',')
            .expect("layout");
        assert_eq!(layout.total_rows, 6);
        assert!(!layout.has_quoted_newlines);
    }

    #[test]
    fn test_build_quote_aware_escaped_quotes() {
        // ""-escaped quotes toggle parity twice; rows stay aligned.
        let bytes = b"h\n\"a \"\"quoted\"\" word\",1\nplain,2\n";
        let layout =
            PageMap::build(bytes, true, DEFAULT_PAGE_SIZE, vec![], true, b',').expect("layout");
        assert_eq!(layout.total_rows, 2);
        assert!(!layout.has_quoted_newlines);
    }

    #[test]
    fn test_build_quote_aware_clean_file_unflagged() {
        let bytes = b"h\na,1\nb,2\nc,3\n";
        let layout =
            PageMap::build(bytes, true, DEFAULT_PAGE_SIZE, vec![], true, b',').expect("layout");
        assert_eq!(layout.total_rows, 3);
        assert!(!layout.has_quoted_newlines);
    }

    #[test]
    fn test_build_quote_aware_pages_use_logical_row_begin() {
        // Force multiple pages with a tiny page size; row_begin values must be
        // logical row numbers even with quoted newlines in earlier pages.
        let layout = PageMap::build(QUOTED_CSV, true, 40, vec![], true, b',').expect("layout");
        assert_eq!(layout.total_rows, 3);
        for w in layout.pages.windows(2) {
            assert!(
                w[0].row_begin < w[1].row_begin || w[1].row_begin == layout.total_rows as u32,
                "row_begin must be monotonically increasing logical rows: {:?}",
                layout.pages
            );
        }
        assert!(layout.pages.iter().all(|p| p.row_begin <= 3));
    }
}
