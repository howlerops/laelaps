//! IDEA-021: what an agent can open of a PDF or a photo.
//!
//! An agent reads text files and pictures, not PDFs. So a PDF gets a text file beside it, with its
//! words page by page, and the prompt says what is not in there: a scan has no words, a locked file
//! gives none. A photo larger than agents take is made smaller, in the way a browser shows it.
//!
//! A file from outside can be broken in any way. Reading happens off the runtime's threads, a page
//! that cannot be read costs only itself, and all of it has [`TIME`].

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use pdf_extract::{Document, PlainTextOutput, output_doc_page};

/// The longest a file may take.
const TIME: Duration = Duration::from_secs(60);
/// The pages and the words that are kept, at most.
const PAGES_MAX: usize = 2_000;
const WORDS_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Agents take a picture of up to 5 MB as base64, which is 3.75 MB of bytes, and 8,000 points a side.
const PICTURE_MAX_BYTES: usize = 3_700_000;
const PICTURE_MAX_SIDE: u32 = 7_900;
/// The longest side of a picture that was made smaller; models see no more than this.
const PICTURE_SIDE: u32 = 2_000;

/// What came out of a PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pdf {
    /// The words of each page, `None` for a page that cannot be read. An empty one is a picture.
    /// `more`: the file goes on after these.
    Pages {
        pages: Vec<Option<String>>,
        more: bool,
    },
    /// It takes a password.
    Locked,
    /// It is no PDF, or a broken one.
    Broken,
}

/// Reads a PDF, off the runtime's threads.
pub async fn pdf(bytes: Vec<u8>) -> Pdf {
    let reading = tokio::task::spawn_blocking(move || read_pdf(&bytes, Instant::now() + TIME));
    // A page that never ends keeps its thread; the prompt goes on without it.
    match tokio::time::timeout(TIME + Duration::from_secs(5), reading).await {
        Ok(Ok(pdf)) => pdf,
        _ => Pdf::Broken,
    }
}

fn read_pdf(bytes: &[u8], until: Instant) -> Pdf {
    let opened = catch_unwind(|| {
        let mut doc = Document::load_mem(bytes).ok()?;
        // Many files are "protected" with an empty password, and open for everybody.
        let locked = doc.is_encrypted() && doc.decrypt("").is_err();
        Some((doc, locked))
    });
    let doc = match opened {
        Ok(Some((_, true))) => return Pdf::Locked,
        Ok(Some((doc, false))) => doc,
        _ => return Pdf::Broken,
    };
    let count = doc.get_pages().len();
    if count == 0 {
        return Pdf::Broken;
    }
    let mut pages = Vec::new();
    let mut size = 0;
    for number in 1..=count.min(PAGES_MAX) {
        if size > WORDS_MAX_BYTES || Instant::now() > until {
            break;
        }
        let page = catch_unwind(AssertUnwindSafe(|| {
            let mut out = String::new();
            let mut to = PlainTextOutput::new(&mut out);
            let number = u32::try_from(number).unwrap_or(u32::MAX);
            output_doc_page(&doc, &mut to, number).ok()?;
            Some(tidy(&out))
        }));
        let page = page.ok().flatten();
        size += page.as_ref().map_or(0, String::len);
        pages.push(page);
    }
    let more = pages.len() < count;
    Pdf::Pages { pages, more }
}

/// No line ends in spaces, and no two empty lines follow each other.
fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut empty = true;
    for line in text.lines().map(str::trim_end) {
        if !(line.is_empty() && empty) {
            out.push_str(line);
            out.push('\n');
        }
        empty = line.is_empty();
    }
    out.trim_end().to_owned()
}

/// The text file that goes beside a PDF, `None` when it has no words at all.
pub fn words(pdf: &Pdf) -> Option<String> {
    let Pdf::Pages { pages, .. } = pdf else {
        return None;
    };
    if pages.iter().flatten().all(String::is_empty) {
        return None;
    }
    let mut out = String::new();
    for (at, page) in pages.iter().enumerate() {
        out.push_str(&format!("=== Page {} ===\n", at + 1));
        out.push_str(match page {
            None => "(this page could not be read)",
            Some(words) if words.is_empty() => "(no words on this page: a picture or a scan)",
            Some(words) => words,
        });
        out.push_str("\n\n");
    }
    Some(out)
}

/// What the prompt says about a PDF at `path`, whose words are in `words_path` when it has any.
pub fn about(pdf: &Pdf, path: &str, words_path: Option<&str>) -> String {
    let say = "Say so to the person if they ask about it.";
    let pages = match pdf {
        Pdf::Locked => {
            return format!(
                "@{path}\nThis PDF is locked with a password, so its words cannot be read. Tell the \
                 person, and ask for a copy without one."
            );
        }
        Pdf::Broken => {
            return format!(
                "@{path}\nThis PDF could not be opened: it seems broken, or it is no PDF. Tell the \
                 person."
            );
        }
        Pdf::Pages { pages, more } => (pages, *more),
    };
    let (pages, more) = pages;
    let Some(words_path) = words_path else {
        return format!(
            "@{path}\nThis PDF has no words in it: its pages are pictures, a scan perhaps. Tell the \
             person that you cannot read it, and that photos of the pages work."
        );
    };
    let count = pages.len();
    let mut out = format!(
        "@{path}\nThe words of this PDF, page by page ({count} {}), are in @{words_path}. Read them \
         there; pictures in it are left out.",
        if count == 1 { "page" } else { "pages" }
    );
    let without: Vec<usize> = (1..=count)
        .filter(|number| pages[number - 1].as_deref().is_none_or(str::is_empty))
        .collect();
    if !without.is_empty() {
        out.push_str(&format!(
            " No words came from {} {}: a scan or a picture. {say}",
            if without.len() == 1 { "page" } else { "pages" },
            ranges(&without)
        ));
    }
    if more {
        out.push_str(&format!(" The file goes on after page {count}. {say}"));
    }
    out
}

/// "3, 5 to 9".
fn ranges(numbers: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &number in numbers {
        match runs.last_mut() {
            Some((_, last)) if *last + 1 == number => *last = number,
            _ => runs.push((number, number)),
        }
    }
    let runs = runs.iter().map(|(first, last)| match last - first {
        0 => first.to_string(),
        _ => format!("{first} to {last}"),
    });
    runs.collect::<Vec<_>>().join(", ")
}

/// A picture an agent takes: as it is when it fits, and smaller otherwise, as a JPEG. One that cannot
/// be made smaller stays as it is, and the agent says that it is too large.
pub async fn fit(mime: &'static str, bytes: Vec<u8>) -> (&'static str, Vec<u8>) {
    let work = tokio::task::spawn_blocking(move || {
        let smaller = catch_unwind(|| smaller(&bytes)).ok().flatten();
        smaller.map_or((mime, bytes), |small| ("image/jpeg", small))
    });
    work.await.unwrap_or((mime, Vec::new()))
}

fn smaller(bytes: &[u8]) -> Option<Vec<u8>> {
    let reader = || {
        ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()
    };
    let (width, height) = reader()?.into_dimensions().ok()?;
    if bytes.len() <= PICTURE_MAX_BYTES && width.max(height) <= PICTURE_MAX_SIDE {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(1024 * 1024 * 1024);
    let mut reader = reader()?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    // A phone's photo lies on its side and says so in its notes, which the smaller one has not.
    let turned = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(turned) = turned {
        picture.apply_orientation(turned);
    }
    let small = picture.thumbnail(PICTURE_SIDE, PICTURE_SIDE).to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 85)
        .encode_image(&small)
        .ok()?;
    Some(out)
}

#[cfg(test)]
#[path = "readable_tests.rs"]
mod tests;
