use std::fmt::Write;

use super::*;

const RED: Pixel = [255, 0, 0, 255];
const BLUE: Pixel = [0, 0, 255, 255];

fn svg(content: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="16" height="16">{content}</svg>"#
    )
}

fn drawn(text: &str, side: usize) -> Result<Vec<Pixel>, Refused> {
    let folder = Folder::new().map_err(|_| Refused::Unreadable)?;
    let path = folder.file("a.svg", text.as_bytes());
    Icon::load(&path.map_err(|_| Refused::Unreadable)?).map(|icon| icon.at(side))
}

/// Enough of base64 for the tests.
fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let part = |at: usize| u32::from(three.get(at).copied().unwrap_or(0));
        let bits = part(0) << 16 | part(1) << 8 | part(2);
        for digit in 0..4 {
            let index = (bits >> (18 - 6 * digit) & 63) as usize;
            let used = digit <= three.len();
            text.push(if used { char::from(DIGITS[index]) } else { '=' });
        }
    }
    text
}

fn image(href: &str) -> String {
    format!(r#"<image width="16" height="16" xlink:href="{href}"/>"#)
}

fn data(kind: &str, bytes: &[u8]) -> String {
    image(&format!("data:{kind};base64,{}", base64(bytes)))
}

const RECT: &str = r#"<rect width="16" height="16" fill="red"/>"#;

#[test]
fn a_drawing_fills_every_size() -> Result<(), Refused> {
    for side in [1, 16, 48, 77, 154] {
        assert_eq!(drawn(&svg(RECT), side)?, vec![RED; side * side], "{side}");
    }
    assert!(drawn(&svg(RECT), 0)?.is_empty());
    Ok(())
}

#[test]
fn a_drawing_that_is_not_square_is_in_the_middle() -> Result<(), Refused> {
    let wide = svg(RECT).replace(r#"height="16">"#, r#"height="8">"#);
    let pixels = drawn(&wide, 40)?;
    for (index, &pixel) in pixels.iter().enumerate() {
        let inside = (10..30).contains(&(index / 40));
        assert_eq!(pixel, if inside { RED } else { [0; 4] }, "{index}");
    }
    Ok(())
}

#[test]
fn a_broken_drawing_is_refused() {
    let whole = svg(RECT);
    let sizeless = whole.replace(r#"width="16" height="16">"#, r#"width="0" height="16">"#);
    for text in [
        &whole[..whole.len() / 2],
        "<svg",
        "<html/>",
        "\u{feff}",
        &sizeless,
    ] {
        assert_eq!(drawn(text, 16), Err(Refused::Broken), "{text}");
    }
}

#[test]
fn what_is_too_much_is_refused() -> TestResult {
    let long = svg(&" ".repeat(SVG_BYTES as usize));
    assert_eq!(drawn(&long, 16), Err(Refused::TooLarge));
    for (depth, refused) in [(100, false), (10_000, true)] {
        let deep = svg(&format!(
            "{}{RECT}{}",
            "<g>".repeat(depth),
            "</g>".repeat(depth)
        ));
        assert_eq!(drawn(&deep, 16).is_err(), refused, "{depth}");
    }
    // Each line doubles what the one before it draws: 2^40 in all.
    let mut lines = r#"<g id="g0"><rect width="1" height="1"/></g>"#.to_owned();
    for line in 1..=40 {
        let before = line - 1;
        write!(
            lines,
            r##"<g id="g{line}"><use xlink:href="#g{before}"/><use xlink:href="#g{before}"/></g>"##
        )?;
    }
    assert!(drawn(&svg(&lines), 16).is_err());
    Ok(())
}

#[test]
fn pictures_inside_are_drawn() -> TestResult {
    let blue = png((4, 4), BLUE)?;
    // Whatever it says it is.
    for kind in ["image/png", "text/plain", "image/jpeg", "image/svg+xml"] {
        let pixels = drawn(&svg(&data(kind, &blue)), 32)?;
        assert_eq!(pixels[16 * 32 + 16], BLUE, "{kind}");
    }
    Ok(())
}

#[test]
fn pictures_inside_have_a_limit_together() -> TestResult {
    let huge = data("image/png", &header(65535, 65535)?);
    assert_eq!(drawn(&svg(&huge), 16), Err(Refused::TooLarge));
    let large = data("image/png", &header(1500, 1000)?);
    assert!(drawn(&svg(&large.repeat(2)), 16).is_ok());
    assert_eq!(drawn(&svg(&large.repeat(3)), 16), Err(Refused::TooLarge));
    // The same one, used again.
    let again = large.replace("<image", r#"<image id="i""#);
    let uses = r##"<use xlink:href="#i"/>"##.repeat(2);
    let again = svg(&format!("{again}{uses}"));
    assert_eq!(drawn(&again, 16), Err(Refused::TooLarge));
    Ok(())
}

/// What is outside is green, and so must not be seen.
#[test]
fn nothing_outside_of_the_file_is_read() -> TestResult {
    let folder = Folder::new()?;
    let green = png((4, 4), [0, 255, 0, 255])?;
    let picture = folder.file("green.png", &green)?;
    let picture = picture.to_str().ok_or("a path that is not UTF-8")?;
    let nested = svg(&image(picture));
    let drawing = folder.file("green.svg", svg(RECT).replace("red", "lime").as_bytes())?;
    let drawing = drawing.to_str().ok_or("a path that is not UTF-8")?;
    let entity = folder.file("entity", RECT.replace("red", "lime").as_bytes())?;
    let entity = entity.to_str().ok_or("a path that is not UTF-8")?;
    let filter = |href: &str| {
        format!(
            r#"<filter id="f"><feImage xlink:href="{href}"/></filter><g filter="url(#f)">{RECT}</g>"#
        )
    };
    let red = |content: &str| svg(&format!("{RECT}{content}"));
    for text in [
        red(&image(picture)),
        red(&image("green.png")),
        red(&image(&format!("file://{picture}"))),
        red(&image(drawing)),
        red(&data("image/svg+xml", nested.as_bytes())),
        red(&data(
            "image/svg+xml",
            svg(RECT).replace("red", "lime").as_bytes(),
        )),
        red(&filter(picture)),
        red(&format!(r#"<use xlink:href="{drawing}#a"/>"#)),
        red(&format!(r#"<style>@import url("{entity}");</style>"#)),
        format!(
            r#"<!DOCTYPE svg [<!ENTITY e SYSTEM "{entity}">]>{}"#,
            red("&e;")
        ),
        format!(r#"<!DOCTYPE svg SYSTEM "{entity}">{}"#, red("")),
    ] {
        // Refusing all of it is also right.
        if let Ok(pixels) = drawn(&text, 16) {
            assert!(pixels.iter().all(|pixel| pixel[1] == 0), "{text}");
        }
    }
    // The check itself: inside of the file it would be seen.
    let seen = drawn(&red(&data("image/png", &green)), 16)?;
    assert_eq!(seen[8 * 16 + 8], [0, 255, 0, 255]);
    Ok(())
}

#[test]
fn filters_leave_no_color_above_its_alpha() -> Result<(), Refused> {
    let content = r#"<filter id="f"><feColorMatrix values="1 0 0 0 1  0 1 0 0 1  0 0 1 0 1  0 0 0 .3 0"/><feGaussianBlur stdDeviation="2"/></filter><circle cx="8" cy="8" r="5" filter="url(#f)"/>"#;
    let pixels = drawn(&svg(content), 48)?;
    assert!(pixels.iter().any(|pixel| pixel[3] > 0));
    for [red, green, blue, alpha] in pixels {
        assert!(red.max(green).max(blue) <= alpha);
    }
    Ok(())
}
