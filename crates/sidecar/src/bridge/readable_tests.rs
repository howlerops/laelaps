use image::{ImageFormat, Rgb, RgbImage};

use super::*;

const WORDS: &[u8] = include_bytes!("../../tests/fixtures/pdf/words.pdf");
const SCAN: &[u8] = include_bytes!("../../tests/fixtures/pdf/scan.pdf");
const LOCKED: &[u8] = include_bytes!("../../tests/fixtures/pdf/locked.pdf");
const OPEN: &[u8] = include_bytes!("../../tests/fixtures/pdf/open-to-all.pdf");

#[tokio::test]
async fn a_pdf_gives_its_words_page_by_page_and_says_which_pages_have_none() {
    // The second one is "protected" with an empty password, as many forms are.
    for bytes in [WORDS, OPEN] {
        let read = pdf(bytes.to_vec()).await;
        let words = words(&read).expect("words");
        let (first, last) = words.split_once("=== Page 4 ===\n").expect("page 4");
        assert!(first.starts_with("=== Page 1 ===\n"), "{words}");
        assert!(first.contains("Pick the apples before the frost."));
        assert!(first.contains("=== Page 2 ===\n(no words on this page"));
        assert!(last.contains("Sell what is left at the market."));
        let about = about(&read, "a/plan.pdf", Some("a/plan.pdf.txt"));
        assert!(about.starts_with("@a/plan.pdf\n"));
        assert!(about.contains("(4 pages), are in @a/plan.pdf.txt."));
        assert!(
            about.contains("No words came from pages 2 to 3:"),
            "{about}"
        );
    }
}

#[tokio::test]
async fn a_scan_a_locked_file_and_a_broken_one_say_what_they_are() {
    let half = &WORDS[..WORDS.len() / 3];
    let garbage: Vec<u8> = b"%PDF-1.7\n".iter().copied().chain(0..=255).collect();
    for (bytes, says) in [
        (SCAN, "This PDF has no words in it"),
        (LOCKED, "locked with a password"),
        (half, "could not be opened"),
        (&garbage, "could not be opened"),
        (b"", "could not be opened"),
    ] {
        let read = pdf(bytes.to_vec()).await;
        assert_eq!(words(&read), None, "{says}");
        assert!(about(&read, "a.pdf", None).contains(says), "{read:?}");
    }
}

#[test]
fn a_page_that_cannot_be_read_and_a_file_that_goes_on_are_said() {
    let read = Pdf::Pages {
        pages: vec![Some("One".to_owned()), None],
        more: true,
    };
    assert!(words(&read).is_some_and(|text| text.contains("could not be read")));
    let about = about(&read, "a.pdf", Some("a.pdf.txt"));
    assert!(about.contains("page 2:") && about.contains("goes on after page 2"));
    assert_eq!(ranges(&[1, 3, 4, 5, 9, 10]), "1, 3 to 5, 9 to 10");
}

fn picture(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    RgbImage::from_pixel(width, height, Rgb([200, 40, 40]))
        .write_to(&mut out, format)
        .expect("a picture");
    out.into_inner()
}

#[tokio::test]
async fn a_picture_that_fits_stays_as_it_is_and_a_huge_one_gets_smaller() {
    let fits = picture(800, 600, ImageFormat::Png);
    assert_eq!(fit("image/png", fits.clone()).await, ("image/png", fits));

    let (mime, small) = fit("image/png", picture(9_000, 300, ImageFormat::Png)).await;
    assert_eq!(mime, "image/jpeg");
    let small = image::load_from_memory(&small).expect("a jpeg");
    assert_eq!((small.width(), small.height()), (2_000, 67));

    // What cannot be read goes as it is, for the agent to say.
    let broken = vec![0xFF; PICTURE_MAX_BYTES + 1];
    assert_eq!(fit("image/jpeg", broken.clone()).await.1, broken);
}

#[tokio::test]
async fn a_photo_on_its_side_stands_up_when_it_gets_smaller() {
    let photo = picture(8_000, 400, ImageFormat::Jpeg);
    // An Exif block with one entry: orientation 6, a quarter turn clockwise.
    let mut exif =
        b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec();
    let length = u16::try_from(exif.len() + 2).expect("short");
    let mut turned = photo[..2].to_vec();
    turned.extend_from_slice(&[0xFF, 0xE1]);
    turned.extend_from_slice(&length.to_be_bytes());
    turned.append(&mut exif);
    turned.extend_from_slice(&photo[2..]);
    let (_, small) = fit("image/jpeg", turned).await;
    let small = image::load_from_memory(&small).expect("a jpeg");
    assert_eq!((small.width(), small.height()), (100, 2_000));
}
