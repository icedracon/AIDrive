// XLSX cell values through calamine's streaming cell reader. Visible
// worksheets only: hidden sheets, cell comments (notes), macros, embedded
// objects and external links are left out and the coverage says so.
// Formulas are not calculated: a formula cell contributes the value Excel
// stored the last time it calculated, if any.
use crate::text::{Budget, cap_chars, has_text, push_chunks};
use crate::{CHUNK_BYTES, Output, Status};
use calamine::{DataRef, Reader, SheetType, SheetVisible, Xlsx};
use std::io::{BufReader, Read, Seek};
use std::path::Path;

pub const MAX_SHEETS: usize = 64;
pub const MAX_ROWS_PER_SHEET: usize = 10_000;
pub const MAX_ROWS: usize = 50_000;
pub const MAX_CELLS: usize = 250_000;
pub const MAX_CELL_CHARS: usize = 4_096;
pub const MAX_ZIP_TOTAL: u64 = 256 * 1024 * 1024;
pub const MAX_ZIP_PART: u64 = 64 * 1024 * 1024;
pub const MAX_ZIP_ENTRIES: usize = 1_024;

/// Checks the ZIP directory before anything is inflated: a small file that
/// expands to gigabytes (a ZIP bomb) is refused here.
pub fn zip_limits<R: Read + Seek>(reader: R) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|_| "This XLSX file is not a valid ZIP package.".to_owned())?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!(
            "This XLSX file has more than {MAX_ZIP_ENTRIES} parts."
        ));
    }
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|_| "This XLSX file has a damaged part.".to_owned())?;
        if entry.size() > MAX_ZIP_PART {
            return Err("A part of this XLSX file is larger than 64 MiB once unpacked.".to_owned());
        }
        total = total.saturating_add(entry.size());
        if total > MAX_ZIP_TOTAL {
            return Err("This XLSX file is larger than 256 MiB once unpacked.".to_owned());
        }
    }
    Ok(())
}

fn cell_text(value: &DataRef<'_>) -> Option<String> {
    let text = match value {
        DataRef::Empty => return None,
        DataRef::String(s) | DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => s.clone(),
        DataRef::SharedString(s) => (*s).to_owned(),
        DataRef::Int(i) => i.to_string(),
        DataRef::Float(f) => f.to_string(),
        DataRef::Bool(b) => b.to_string(),
        DataRef::DateTime(d) => d.to_string(),
        DataRef::Error(e) => e.to_string(),
    };
    let text = text.replace(['\t', '\r', '\n'], " ");
    has_text(&text).then(|| cap_chars(&text, MAX_CELL_CHARS).0.to_owned())
}

/// Column number (0-based) to its letters: 0 -> A, 27 -> AB.
pub fn column_name(mut col: u32) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + (col % 26) as u8);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    name.reverse();
    String::from_utf8(name).unwrap_or_default()
}

pub fn extract(input: &Path) -> Output {
    let checked = std::fs::File::open(input)
        .map_err(|_| "The file could not be read.".to_owned())
        .and_then(|f| zip_limits(BufReader::new(f)));
    if let Err(detail) = checked {
        return Output::refused("xlsx", Status::Failed, &detail);
    }
    let file = match std::fs::File::open(input) {
        Ok(f) => f,
        Err(_) => return Output::refused("xlsx", Status::Failed, "The file could not be read."),
    };
    let mut workbook: Xlsx<_> = match Xlsx::new(BufReader::new(file)) {
        Ok(w) => w,
        Err(_) => {
            return Output::refused(
                "xlsx",
                Status::Failed,
                "This XLSX file could not be parsed.",
            );
        }
    };
    let metadata = workbook.sheets_metadata().to_vec();
    let mut hidden = Vec::new();
    let mut sheets = Vec::new();
    for sheet in &metadata {
        if sheet.visible != SheetVisible::Visible {
            hidden.push(sheet.name.clone());
        } else if sheet.typ == SheetType::WorkSheet {
            sheets.push(sheet.name.clone());
        }
    }
    let mut budget = Budget::default();
    let mut units = Vec::new();
    let mut summary = Vec::new();
    let mut rows_total = 0usize;
    let mut cells_total = 0usize;
    let mut stopped: Option<&str> = None;
    let mut any_sheet_cut = false;
    let skipped_sheets = sheets.len().saturating_sub(MAX_SHEETS);
    for name in sheets.iter().take(MAX_SHEETS) {
        if stopped.is_some() {
            break;
        }
        let mut reader = match workbook.worksheet_cells_reader(name) {
            Ok(r) => r,
            Err(_) => {
                summary
                    .push(serde_json::json!({"name": name, "rows_read": 0, "error": "unreadable"}));
                continue;
            }
        };
        let mut rows_here = 0usize;
        let mut sheet_cut = false;
        let mut chunk = String::new();
        let mut chunk_first: Option<u32> = None;
        let mut chunk_last = 0u32;
        let mut line = String::new();
        let mut line_row: Option<u32> = None;
        let flush_line = |line: &mut String,
                          row: u32,
                          chunk: &mut String,
                          first: &mut Option<u32>,
                          last: &mut u32,
                          units: &mut Vec<crate::Unit>,
                          budget: &mut Budget|
         -> bool {
            if line.is_empty() {
                return false;
            }
            let entry = format!("row {}: {}\n", row + 1, line);
            line.clear();
            let (kept, cut) = budget.take(&entry);
            if chunk.len() + kept.len() > CHUNK_BYTES && !chunk.is_empty() {
                let locator = serde_json::json!({"sheet": name, "rows": [first.unwrap_or(row) + 1, *last + 1]});
                push_chunks(units, locator, chunk);
                chunk.clear();
                *first = None;
            }
            if first.is_none() {
                *first = Some(row);
            }
            *last = row;
            chunk.push_str(kept);
            cut
        };
        loop {
            let cell = match reader.next_cell() {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(_) => {
                    sheet_cut = true;
                    break;
                }
            };
            cells_total += 1;
            if cells_total > MAX_CELLS {
                stopped = Some("cells");
                break;
            }
            let (row, col) = cell.get_position();
            let Some(text) = cell_text(cell.get_value()) else {
                continue;
            };
            if line_row != Some(row) {
                if let Some(prev) = line_row
                    && flush_line(
                        &mut line,
                        prev,
                        &mut chunk,
                        &mut chunk_first,
                        &mut chunk_last,
                        &mut units,
                        &mut budget,
                    )
                {
                    stopped = Some("text");
                    break;
                }
                rows_here += 1;
                rows_total += 1;
                if rows_here > MAX_ROWS_PER_SHEET {
                    sheet_cut = true;
                    rows_here -= 1;
                    rows_total -= 1;
                    line_row = None;
                    break;
                }
                if rows_total > MAX_ROWS {
                    stopped = Some("rows");
                    rows_here -= 1;
                    rows_total -= 1;
                    line_row = None;
                    break;
                }
                line_row = Some(row);
            }
            if !line.is_empty() {
                line.push('\t');
            }
            line.push_str(&format!("{}={}", column_name(col), text));
        }
        if let Some(prev) = line_row
            && flush_line(
                &mut line,
                prev,
                &mut chunk,
                &mut chunk_first,
                &mut chunk_last,
                &mut units,
                &mut budget,
            )
        {
            stopped = Some("text");
        }
        if !chunk.is_empty() {
            let locator = serde_json::json!({"sheet": name, "rows": [chunk_first.unwrap_or(0) + 1, chunk_last + 1]});
            push_chunks(&mut units, locator, &chunk);
        }
        summary.push(serde_json::json!({"name": name, "rows_read": rows_here, "cut": sheet_cut}));
        any_sheet_cut |= sheet_cut;
        if budget.full() && stopped.is_none() {
            stopped = Some("text");
        }
    }
    if skipped_sheets > 0 && stopped.is_none() {
        stopped = Some("sheets");
    }
    let any_text = units.iter().any(|u| has_text(&u.text));
    let stopped = stopped.or(any_sheet_cut.then_some("rows_per_sheet"));
    let status = match (any_text, stopped) {
        (false, None) => Status::Empty,
        (_, Some(_)) => Status::Partial,
        (true, None) => Status::Done,
    };
    let detail = match (&status, stopped) {
        (Status::Empty, _) => Some("No cell values found in the visible sheets.".to_owned()),
        (Status::Partial, Some("rows_per_sheet")) => Some(format!(
            "Only the first {MAX_ROWS_PER_SHEET} rows with values are read in each sheet."
        )),
        (Status::Partial, Some("rows")) => Some(format!(
            "Only the first {MAX_ROWS} rows with values are read in a workbook."
        )),
        (Status::Partial, Some("cells")) => Some(format!(
            "Only the first {MAX_CELLS} cells are read in a workbook."
        )),
        (Status::Partial, Some("sheets")) => {
            Some(format!("Only the first {MAX_SHEETS} sheets are read."))
        }
        (Status::Partial, _) => Some("Text stops at the size limit for one file.".to_owned()),
        _ => None,
    };
    Output {
        format: "xlsx",
        status,
        detail,
        coverage: serde_json::json!({
            "sheets": summary,
            "sheets_skipped": skipped_sheets,
            "hidden_sheets": hidden,
            "excluded": ["hidden sheets", "cell comments", "formulas (stored values only)", "macros", "embedded objects"],
            "rows_read": rows_total,
            "stopped_by": stopped,
        }),
        units,
    }
}
