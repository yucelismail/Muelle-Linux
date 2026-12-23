use std::{env, fs};

use super::*;

/// A catalog as `msgfmt` writes it, without the hash table.
pub(crate) fn catalog(texts: &[(&str, &str)], big_endian: bool) -> Vec<u8> {
    let mut texts = texts.to_vec();
    texts.sort_unstable();
    let count = texts.len() as u32;
    let number = |value: u32| {
        if big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    };
    let mut head = Vec::new();
    for value in [MAGIC, 0, count, 28, 28 + count * 8, 0, 0] {
        head.extend(number(value));
    }
    let (mut tables, mut data) = (Vec::new(), Vec::new());
    let start = 28 + count * 16;
    let originals = texts.iter().map(|text| text.0);
    for text in originals.chain(texts.iter().map(|text| text.1)) {
        tables.extend(number(text.len() as u32));
        tables.extend(number(start + data.len() as u32));
        data.extend(text.as_bytes());
        data.push(0);
    }
    [head, tables, data].concat()
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = env::temp_dir().join(format!("muelle-xdg-{}-mo-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        Self(folder)
    }

    fn write(&self, tag: &str, bytes: &[u8]) -> io::Result<()> {
        let folder = self.0.join(tag).join("LC_MESSAGES");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("app.mo"), bytes)
    }

    fn find(&self, tags: &[&str], domain: &str, text: &str) -> Option<String> {
        let tags: Vec<_> = tags.iter().map(|&tag| tag.to_owned()).collect();
        translate(std::slice::from_ref(&self.0), &tags, domain, text)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TEXTS: [(&str, &str); 7] = [
    ("", "Content-Type: text/plain; charset=UTF-8\n"),
    ("File", "Dosya"),
    ("Files", "Dosyalar"),
    ("Files and folders", "Dosyalar ve klasörler"),
    ("Text\0Texts", "Metin\0Metinler"),
    ("Untranslated", ""),
    ("Çizim", "Drawing"),
];

#[test]
fn every_text_is_found_in_both_byte_orders() -> io::Result<()> {
    let folder = Folder::new("orders");
    for big_endian in [false, true] {
        folder.write("tr", &catalog(&TEXTS, big_endian))?;
        let find = |text| folder.find(&["tr_TR", "tr"], "app", text);
        assert_eq!(find("File").as_deref(), Some("Dosya"));
        assert_eq!(find("Files").as_deref(), Some("Dosyalar"));
        let long = find("Files and folders");
        assert_eq!(long.as_deref(), Some("Dosyalar ve klasörler"));
        assert_eq!(find("Text").as_deref(), Some("Metin"));
        assert_eq!(find("Çizim").as_deref(), Some("Drawing"));
        for missing in ["", "A", "Fil", "Files and", "Untranslated", "Z", "İ"] {
            assert_eq!(find(missing), None, "{missing}");
        }
    }
    Ok(())
}

#[test]
fn the_better_language_wins_and_the_next_one_fills_gaps() -> io::Result<()> {
    let folder = Folder::new("languages");
    folder.write("pt_BR", &catalog(&[("Files", "Arquivos")], false))?;
    let other = [("Files", "Ficheiros"), ("Text", "Texto")];
    folder.write("pt", &catalog(&other, false))?;
    let find = |text| folder.find(&["pt_BR", "pt"], "app", text);
    assert_eq!(find("Files").as_deref(), Some("Arquivos"));
    assert_eq!(find("Text").as_deref(), Some("Texto"));
    assert_eq!(folder.find(&[], "app", "Files"), None);
    assert_eq!(folder.find(&["pt"], "other", "Files"), None);
    Ok(())
}

#[test]
fn a_domain_cannot_lead_elsewhere() -> io::Result<()> {
    let folder = Folder::new("elsewhere");
    folder.write("tr", &catalog(&TEXTS, false))?;
    for domain in [
        "",
        ".",
        "..",
        "../LC_MESSAGES/app",
        "/app",
        "a\\app",
        "C:app",
        "app\0",
    ] {
        assert_eq!(folder.find(&["tr"], domain, "Files"), None, "{domain}");
    }
    assert_eq!(folder.find(&["../tr"], "app", "Files"), None);
    Ok(())
}

/// Wherever it is cut or changed, there is an answer and no panic.
#[test]
fn damaged_catalogs_are_only_no_help() -> io::Result<()> {
    let folder = Folder::new("damaged");
    let whole = catalog(&TEXTS, false);
    for length in 0..whole.len() {
        folder.write("tr", &whole[..length])?;
        let found = folder.find(&["tr"], "app", "Files");
        assert!(found.is_none_or(|text| text == "Dosyalar"));
    }
    for at in 0..28 + TEXTS.len() * 16 {
        let mut damaged = whole.clone();
        damaged[at] = 0xFF;
        folder.write("tr", &damaged)?;
        folder.find(&["tr"], "app", "Files");
    }
    let mut later = whole.clone();
    later[6] = 2;
    folder.write("tr", &later)?;
    assert_eq!(folder.find(&["tr"], "app", "Files"), None);
    // Not UTF-8: the next language is asked.
    let mut other = whole;
    let at = other.windows(8).position(|text| text == b"Dosyalar");
    let at = at.ok_or(io::ErrorKind::NotFound)?;
    other[at] = 0xFF;
    folder.write("tr", &other)?;
    folder.write("de", &catalog(&[("Files", "Dateien")], false))?;
    let found = folder.find(&["tr", "de"], "app", "Files");
    assert_eq!(found.as_deref(), Some("Dateien"));
    // Only the first form counts, however long the others are.
    let long = "a".repeat(MAX_TEXT + 1);
    let forms = format!("Dosyalar\0{long}");
    folder.write("tr", &catalog(&[("Files", &forms)], false))?;
    let found = folder.find(&["tr"], "app", "Files");
    assert_eq!(found.as_deref(), Some("Dosyalar"));
    folder.write("tr", &catalog(&[("Files", &long)], false))?;
    assert_eq!(folder.find(&["tr"], "app", "Files"), None);
    Ok(())
}

#[test]
fn a_better_language_wins_over_a_better_folder() -> io::Result<()> {
    let (first, second) = (Folder::new("first"), Folder::new("second"));
    first.write(
        "pt",
        &catalog(&[("Files", "Ficheiros"), ("Text", "Texto")], false),
    )?;
    second.write("pt_BR", &catalog(&[("Files", "Arquivos")], false))?;
    second.write(
        "pt",
        &catalog(&[("Text", "Outro"), ("File", "Ficheiro")], false),
    )?;
    let folders = [first.0.clone(), second.0.clone()];
    let tags = ["pt_BR".to_owned(), "pt".to_owned()];
    let find = |text| translate(&folders, &tags, "app", text);
    assert_eq!(find("Files").as_deref(), Some("Arquivos"));
    assert_eq!(find("Text").as_deref(), Some("Texto"));
    assert_eq!(find("File").as_deref(), Some("Ficheiro"));
    Ok(())
}
