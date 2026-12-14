// PDF text through PDFium (pdfium-render, PDFium loaded from a given DLL).
// Only the text PDFium finds on each page: no OCR, no rendering, no
// JavaScript (the shipped PDFium is built without V8 and XFA).
use crate::text::{Budget, cap_chars, has_text, push_chunks};
use crate::{Output, Status};
use pdfium_render::prelude::*;
use std::path::Path;

pub const MAX_PAGES: usize = 500;
pub const MAX_PAGE_CHARS: usize = 64_000;
/// Pages without text listed by number in the coverage, at most this many.
const LISTED_EMPTY_PAGES: usize = 50;

pub fn extract(input: &Path, library: &Path) -> Output {
    let bindings = match Pdfium::bind_to_library(library) {
        Ok(b) => b,
        Err(_) => {
            return Output::refused("pdf", Status::Failed, "The PDF reader could not be loaded.");
        }
    };
    let pdfium = Pdfium::new(bindings);
    let document = match pdfium.load_pdf_from_file(input, None) {
        Ok(d) => d,
        Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)) => {
            return Output::refused(
                "pdf",
                Status::Password,
                "This PDF is encrypted; text can't be read without its password.",
            );
        }
        Err(_) => {
            return Output::refused("pdf", Status::Failed, "This PDF could not be parsed.");
        }
    };
    let pages = document.pages();
    let total = pages.len() as usize;
    let mut budget = Budget::default();
    let mut units = Vec::new();
    let mut read = 0usize;
    let mut without_text = Vec::new();
    let mut without_text_count = 0usize;
    let mut cut_pages = Vec::new();
    let mut stopped = None;
    for index in 0..total.min(MAX_PAGES) {
        if budget.full() {
            stopped = Some("text");
            break;
        }
        let number = index + 1;
        let text = match pages
            .get(index as PdfPageIndex)
            .and_then(|p| p.text().map(|t| t.all()))
        {
            Ok(t) => t,
            Err(_) => {
                without_text_count += 1;
                if without_text.len() < LISTED_EMPTY_PAGES {
                    without_text.push(number);
                }
                read += 1;
                continue;
            }
        };
        read += 1;
        let text = text.replace('\r', "");
        if !has_text(&text) {
            without_text_count += 1;
            if without_text.len() < LISTED_EMPTY_PAGES {
                without_text.push(number);
            }
            continue;
        }
        let (page_text, page_cut) = cap_chars(&text, MAX_PAGE_CHARS);
        if page_cut {
            cut_pages.push(number);
        }
        let (kept, out_of_budget) = budget.take(page_text);
        push_chunks(&mut units, serde_json::json!({ "page": number }), kept);
        if out_of_budget {
            stopped = Some("text");
            break;
        }
    }
    if stopped.is_none() && total > MAX_PAGES {
        stopped = Some("pages");
    }
    let status = if units.is_empty() {
        if stopped.is_some() {
            Status::Partial
        } else {
            Status::Empty
        }
    } else if stopped.is_some() || !cut_pages.is_empty() {
        Status::Partial
    } else {
        Status::Done
    };
    let detail = match status {
        Status::Empty => {
            Some("No extractable text found (the pages may be scanned images).".to_owned())
        }
        Status::Partial => Some(match stopped {
            Some("pages") => format!("Only the first {MAX_PAGES} pages are read."),
            Some(_) => "Text stops at the size limit for one file.".to_owned(),
            None => format!("Pages longer than {MAX_PAGE_CHARS} characters are cut."),
        }),
        _ => None,
    };
    Output {
        format: "pdf",
        status,
        detail,
        coverage: serde_json::json!({
            "pages_total": total,
            "pages_read": read,
            "pages_without_text": without_text_count,
            "pages_without_text_listed": without_text,
            "pages_cut": cut_pages,
            "stopped_by": stopped,
        }),
        units,
    }
}
