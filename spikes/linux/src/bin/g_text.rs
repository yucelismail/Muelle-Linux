//! Phase 0 spike (g): labels in Arabic, Hindi and other scripts with
//! cosmic-text, and the memory they cost (plan-linux.md §11). Result
//! paragraph: plan-linux.md §20.
//!
//! Usage: `g-text [--fonts MODE] [--family NAME] [--weight N] [--size PX]
//! [--scale F] [--locale TAG] [--labels FILE] [--width PX] [--drop]
//! [--dump] [--ppm FILE]`
//!
//! - `--fonts system` loads every installed font, cosmic-text's default.
//! - `--fonts matched` (the default) asks libfontconfig for the UI family
//!   only, shapes, and asks again for the characters that had no glyph.
//! - `--fonts fc-match` does the same through the `fc-match` program, so the
//!   library never enters this process.
//! - `--labels FILE` reads one label per line; the default is a short list.
//! - `--width PX` cuts longer labels with an ellipsis.
//! - `--drop` ends by freeing the fonts and keeping only the label bitmaps.
//! - `--dump` prints every glyph as JSON for `g-text/hb-check.py`;
//!   `--ppm FILE` writes all labels as one picture.
//!
//! Each `stage=` line gives the time since the start and the memory of the
//! process (kB): `pss`, `dirty` (Private_Dirty), and the part of `pss` that
//! is mapped font files and fontconfig caches (clean pages, which the kernel
//! can drop).

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    text::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("g-text runs on Linux only.");
    std::process::exit(1);
}

/// The face number in a font file. fontconfig adds the named instance of a
/// variable font in the upper half.
#[cfg(target_os = "linux")]
fn face_index(index: u32) -> u32 {
    index & 0xffff
}

/// The few libfontconfig calls the dock needs.
#[cfg(target_os = "linux")]
mod fontconfig {
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_void},
        path::PathBuf,
        ptr::null_mut,
    };

    use anyhow::{Result, bail};

    const MATCH_PATTERN: c_int = 0;
    const RESULT_MATCH: c_int = 0;

    #[link(name = "fontconfig")]
    unsafe extern "C" {
        fn FcInit() -> c_int;
        fn FcFini();
        fn FcPatternCreate() -> *mut c_void;
        fn FcPatternDestroy(pattern: *mut c_void);
        fn FcPatternAddString(p: *mut c_void, object: *const c_char, s: *const u8) -> c_int;
        fn FcPatternAddInteger(p: *mut c_void, object: *const c_char, i: c_int) -> c_int;
        fn FcPatternAddCharSet(p: *mut c_void, object: *const c_char, c: *const c_void) -> c_int;
        fn FcPatternGetString(
            p: *const c_void,
            object: *const c_char,
            n: c_int,
            s: *mut *mut u8,
        ) -> c_int;
        fn FcPatternGetInteger(
            p: *const c_void,
            object: *const c_char,
            n: c_int,
            i: *mut c_int,
        ) -> c_int;
        fn FcCharSetCreate() -> *mut c_void;
        fn FcCharSetDestroy(charset: *mut c_void);
        fn FcCharSetAddChar(charset: *mut c_void, c: u32) -> c_int;
        fn FcConfigSubstitute(config: *mut c_void, p: *mut c_void, kind: c_int) -> c_int;
        fn FcDefaultSubstitute(pattern: *mut c_void);
        fn FcFontMatch(config: *mut c_void, p: *mut c_void, result: *mut c_int) -> *mut c_void;
        fn FcWeightFromOpenType(weight: c_int) -> c_int;
    }

    /// The loaded configuration. fontconfig counts `FcInit` calls, so there
    /// is one per value and `FcFini` really frees the mapped caches.
    pub struct Library(());

    impl Library {
        pub fn open() -> Result<Self> {
            // SAFETY: called from the one thread that uses fontconfig.
            if unsafe { FcInit() } == 0 {
                bail!("fontconfig did not start");
            }
            Ok(Self(()))
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: pairs with `open`; no fontconfig object outlives
            // `match_file`.
            unsafe { FcFini() }
        }
    }

    /// The font file, and the face in it, that fontconfig picks for `family`, `weight` (CSS scale) and
    /// `lang`, preferring one that has all of `chars`.
    pub fn match_file(
        _library: &Library,
        family: &str,
        weight: u16,
        lang: &str,
        chars: &[char],
    ) -> Result<(PathBuf, u32)> {
        let family = CString::new(family)?;
        let lang = CString::new(lang)?;
        // SAFETY: every pattern and charset is created, used and destroyed
        // here on one thread; fontconfig copies what is added to a pattern,
        // and the returned string is copied before its pattern is destroyed.
        unsafe {
            let pattern = FcPatternCreate();
            FcPatternAddString(pattern, c"family".as_ptr(), family.as_ptr().cast());
            FcPatternAddString(pattern, c"lang".as_ptr(), lang.as_ptr().cast());
            FcPatternAddInteger(
                pattern,
                c"weight".as_ptr(),
                FcWeightFromOpenType(weight.into()),
            );
            if !chars.is_empty() {
                let charset = FcCharSetCreate();
                for c in chars {
                    FcCharSetAddChar(charset, u32::from(*c));
                }
                FcPatternAddCharSet(pattern, c"charset".as_ptr(), charset);
                FcCharSetDestroy(charset);
            }
            FcConfigSubstitute(null_mut(), pattern, MATCH_PATTERN);
            FcDefaultSubstitute(pattern);
            let mut result = RESULT_MATCH;
            let found = FcFontMatch(null_mut(), pattern, &raw mut result);
            FcPatternDestroy(pattern);
            if found.is_null() {
                bail!("fontconfig found no font");
            }
            let mut file: *mut u8 = null_mut();
            let got = FcPatternGetString(found, c"file".as_ptr(), 0, &raw mut file);
            let path = if got == RESULT_MATCH && !file.is_null() {
                let bytes = CStr::from_ptr(file.cast()).to_bytes();
                Some(PathBuf::from(
                    std::str::from_utf8(bytes).unwrap_or_default(),
                ))
            } else {
                None
            };
            let mut index = 0;
            FcPatternGetInteger(found, c"index".as_ptr(), 0, &raw mut index);
            FcPatternDestroy(found);
            let path = path.ok_or_else(|| anyhow::anyhow!("fontconfig returned no file"))?;
            Ok((path, super::face_index(index.cast_unsigned())))
        }
    }
}

#[cfg(target_os = "linux")]
mod text {
    use std::{
        collections::BTreeSet,
        env,
        fmt::Write as _,
        fs,
        io::{BufRead, BufReader},
        path::PathBuf,
        process::Command,
        time::{Duration, Instant},
    };

    use anyhow::{Context, Result, bail};
    use cosmic_text::{
        Attrs, Buffer, Color, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics,
        Shaping, SwashCache, Weight, Wrap, fontdb,
    };

    use super::fontconfig;

    const LABELS: &[&str] = &[
        "Files",
        "العربية",
        "إعادة التشغيل…",
        "لا توجد تطبيقات مفتوحة",
        "हिन्दी",
        "दिनांक और समय सेटिंग…",
        "संशोधन की तारीख",
        "Claude Code (العربية)",
    ];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Fonts {
        System,
        Matched,
        FcMatch,
    }

    #[derive(Debug)]
    pub struct Options {
        pub fonts: Fonts,
        pub family: String,
        pub weight: u16,
        pub size: f32,
        pub scale: f32,
        pub locale: String,
        pub labels: Option<PathBuf>,
        pub width: Option<f32>,
        pub drop: bool,
        pub dump: bool,
        pub ppm: Option<PathBuf>,
    }

    pub fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Options> {
        let mut options = Options {
            fonts: Fonts::Matched,
            family: "sans-serif".into(),
            weight: 500,
            size: 13.0,
            scale: 1.0,
            locale: "en".into(),
            labels: None,
            width: None,
            drop: false,
            dump: false,
            ppm: None,
        };
        while let Some(arg) = args.next() {
            let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "--fonts" => {
                    options.fonts = match value()?.as_str() {
                        "system" => Fonts::System,
                        "matched" => Fonts::Matched,
                        "fc-match" => Fonts::FcMatch,
                        other => bail!("unknown font mode {other}"),
                    }
                }
                "--family" => options.family = value()?,
                "--weight" => options.weight = value()?.parse()?,
                "--size" => options.size = value()?.parse()?,
                "--scale" => options.scale = value()?.parse()?,
                // Plain "zh" matches every Chinese, Japanese and Korean face
                // of a collection alike, and fontconfig takes the first.
                "--locale" => {
                    options.locale = match value()?.as_str() {
                        "zh" => "zh-cn".into(),
                        other => other.to_owned(),
                    }
                }
                "--labels" => options.labels = Some(value()?.into()),
                "--width" => options.width = Some(value()?.parse()?),
                "--drop" => options.drop = true,
                "--dump" => options.dump = true,
                "--ppm" => options.ppm = Some(value()?.into()),
                other => bail!("unknown argument {other}"),
            }
        }
        if !(options.size > 0.0 && options.scale > 0.0) {
            bail!("--size and --scale must be positive");
        }
        Ok(options)
    }

    /// The fonts in use, and how to find more of them.
    struct Fontset {
        system: FontSystem,
        mode: Fonts,
        /// The family fontconfig was asked for.
        wanted: String,
        /// The family the labels use: the real name of the first font.
        family: String,
        weight: u16,
        files: Vec<(PathBuf, u32)>,
        /// Characters that no font has, so each costs one search and not one
        /// per label.
        looked_up: BTreeSet<char>,
        lookups: Vec<Duration>,
        library: Option<fontconfig::Library>,
    }

    impl Fontset {
        fn new(options: &Options) -> Result<Self> {
            let mut set = Self {
                system: FontSystem::new_with_locale_and_db(
                    options.locale.clone(),
                    fontdb::Database::new(),
                ),
                mode: options.fonts,
                wanted: options.family.clone(),
                family: options.family.clone(),
                weight: options.weight,
                files: Vec::new(),
                looked_up: BTreeSet::new(),
                lookups: Vec::new(),
                library: None,
            };
            if set.mode == Fonts::System {
                set.system.db_mut().load_system_fonts();
                // cosmic-text cannot resolve "sans-serif" the user's way.
                let font = set.find(&[])?;
                set.family = set.family_of(&font).context("the UI font is not loaded")?;
            } else {
                let font = set.find(&[])?;
                set.load(font.clone())?;
                set.family = set.family_of(&font).context("the UI font has no family")?;
            }
            Ok(set)
        }

        fn family_of(&self, (file, index): &(PathBuf, u32)) -> Option<String> {
            self.system
                .db()
                .faces()
                .find(|face| source_path(&face.source) == Some(file) && face.index == *index)
                .and_then(|face| face.families.first())
                .map(|(name, _)| name.clone())
        }

        fn find(&mut self, chars: &[char]) -> Result<(PathBuf, u32)> {
            let start = Instant::now();
            let locale = language_of(chars, self.system.locale());
            let font = if self.mode == Fonts::FcMatch {
                let mut pattern = format!("{}:lang={locale}", self.wanted);
                let weight = fc_weight(self.weight);
                write!(pattern, ":weight={weight}")?;
                if !chars.is_empty() {
                    let codes: Vec<String> = chars
                        .iter()
                        .map(|c| format!("{:x}", u32::from(*c)))
                        .collect();
                    write!(pattern, ":charset={}", codes.join(" "))?;
                }
                let output = Command::new("fc-match")
                    .args(["-f", "%{index} %{file}", &pattern])
                    .output()
                    .context("fc-match did not run")?;
                let answer = String::from_utf8(output.stdout)?;
                let (index, file) = answer.split_once(' ').context("fc-match found no font")?;
                (PathBuf::from(file), super::face_index(index.parse()?))
            } else {
                let library = match self.library.take() {
                    Some(library) => library,
                    None => fontconfig::Library::open()?,
                };
                let font =
                    fontconfig::match_file(&library, &self.wanted, self.weight, locale, chars);
                self.library = Some(library);
                font?
            };
            self.lookups.push(start.elapsed());
            Ok(font)
        }

        /// Adds one face of a font file; false if it is already there. The
        /// other faces of a collection are left out, because cosmic-text would
        /// otherwise take the first one (Japanese forms in a Chinese label).
        fn load(&mut self, font: (PathBuf, u32)) -> Result<bool> {
            if self.files.contains(&font) {
                return Ok(false);
            }
            let db = self.system.db_mut();
            let ids = db.load_font_source(fontdb::Source::File(font.0.clone()));
            if ids.is_empty() {
                bail!("cannot read {}", font.0.display());
            }
            for id in ids {
                if db.face(id).is_some_and(|face| face.index != font.1) {
                    db.remove_face(id);
                }
            }
            self.files.push(font);
            Ok(true)
        }

        /// Shapes one label, adding a font for characters without a glyph.
        fn shape(&mut self, text: &str, options: &Options) -> Result<Buffer> {
            loop {
                let mut buffer = self.shape_once(text, options);
                if self.mode == Fonts::System {
                    return Ok(buffer);
                }
                let missing: Vec<char> = missing_chars(&mut buffer, text)
                    .into_iter()
                    .filter(|c| !self.looked_up.contains(c))
                    .collect();
                if missing.is_empty() {
                    return Ok(buffer);
                }
                let font = self.find(&missing)?;
                // One label can need several fonts (an emoji and Chinese), so
                // the search ends only when it brings nothing new.
                if !self.load(font)? {
                    self.looked_up.extend(missing);
                    return Ok(buffer);
                }
            }
        }

        fn shape_once(&mut self, text: &str, options: &Options) -> Buffer {
            let mut buffer = Buffer::new_empty(Metrics::new(options.size, options.size * 1.4));
            buffer.set_wrap(Wrap::None);
            buffer.set_size(options.width, None);
            if options.width.is_some() {
                buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
            }
            let attrs = Attrs::new()
                .family(Family::Name(&self.family))
                .weight(Weight(options.weight));
            buffer.set_text(text, &attrs, Shaping::Advanced, None);
            buffer.shape_until_scroll(&mut self.system, false);
            buffer
        }
    }

    /// The language to ask fontconfig for. It ranks the language above the
    /// family, so asking for Arabic letters in an English session gives a
    /// font that also claims English (DejaVu Sans) and not the Arabic UI font.
    /// The session language wins when it uses the script itself.
    pub fn language_of<'a>(chars: &[char], locale: &'a str) -> &'a str {
        let base = locale.split(['-', '_']).next().unwrap_or(locale);
        let Some(first) = chars.iter().find(|c| c.is_alphabetic()) else {
            return locale;
        };
        let (own, language): (&[&str], &str) = match u32::from(*first) {
            0x0600..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => {
                (&["ar", "fa", "ur", "ps", "ku", "ug"], "ar")
            }
            0x0900..=0x097F => (&["hi", "mr", "ne", "sa"], "hi"),
            0x0980..=0x09FF => (&["bn", "as"], "bn"),
            0x3040..=0x30FF => (&["ja"], "ja"),
            0x1100..=0x11FF | 0xAC00..=0xD7AF => (&["ko"], "ko"),
            0x3400..=0x9FFF => (&["zh", "ja", "ko"], "zh-cn"),
            _ => return locale,
        };
        if own.contains(&base) {
            locale
        } else {
            language
        }
    }

    /// fontconfig's weight for a CSS weight (the values `FcWeightFromOpenType`
    /// gives), for the `fc-match` command line.
    pub fn fc_weight(css: u16) -> u16 {
        match css {
            0..=349 => 50,
            350..=449 => 80,
            450..=549 => 100,
            550..=649 => 180,
            _ => 200,
        }
    }

    fn source_path(source: &fontdb::Source) -> Option<&PathBuf> {
        match source {
            fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => Some(path),
            fontdb::Source::Binary(_) => None,
        }
    }

    fn missing_chars(buffer: &mut Buffer, text: &str) -> BTreeSet<char> {
        buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .filter(|glyph| glyph.glyph_id == 0)
            .filter_map(|glyph| text.get(glyph.start..glyph.end))
            .flat_map(str::chars)
            .collect()
    }

    /// A label as the dock would keep it: RGBA, premultiplication aside.
    struct Bitmap {
        width: usize,
        height: usize,
        pixels: Vec<[u8; 4]>,
    }

    fn draw(set: &mut Fontset, cache: &mut SwashCache, buffer: &Buffer, scale: f32) -> Bitmap {
        const PAD: f32 = 4.0;
        let mut width = 0.0_f32;
        let mut height = 0.0_f32;
        // With a width set, a right-to-left line starts at the right end.
        let left = buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .map(|glyph| glyph.x)
            .reduce(f32::min)
            .unwrap_or(0.0);
        for run in buffer.layout_runs() {
            width = width.max(run.line_w);
            height = height.max(run.line_top + run.line_height);
        }
        let mut bitmap = Bitmap {
            width: ((width + 2.0 * PAD) * scale).ceil() as usize,
            height: ((height + 2.0 * PAD) * scale).ceil() as usize,
            pixels: Vec::new(),
        };
        bitmap
            .pixels
            .resize(bitmap.width * bitmap.height, [0, 0, 0, 0]);
        for run in buffer.layout_runs() {
            for glyph in run.glyphs {
                let physical =
                    glyph.physical(((PAD - left) * scale, (PAD + run.line_y) * scale), scale);
                let white = Color::rgb(255, 255, 255);
                cache.with_pixels(&mut set.system, physical.cache_key, white, |x, y, color| {
                    let (x, y) = (physical.x + x, physical.y + y);
                    let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
                        return;
                    };
                    if x < bitmap.width && y < bitmap.height {
                        let pixel = &mut bitmap.pixels[y * bitmap.width + x];
                        if color.a() > pixel[3] {
                            *pixel = [color.r(), color.g(), color.b(), color.a()];
                        }
                    }
                });
            }
        }
        bitmap
    }

    #[derive(Default)]
    struct Memory {
        pss: u64,
        dirty: u64,
        font_files: u64,
        fontconfig: u64,
    }

    fn memory() -> Memory {
        let mut memory = Memory::default();
        let Ok(file) = fs::File::open("/proc/self/smaps") else {
            return memory;
        };
        let mut path = String::new();
        // Line by line, so the measurement does not grow the heap.
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let mut words = line.split_whitespace();
            let Some(first) = words.next() else { continue };
            if !first.ends_with(':') {
                path = words.nth(4).unwrap_or_default().to_lowercase();
                continue;
            }
            let value: u64 = words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
            match first {
                "Pss:" => {
                    memory.pss += value;
                    if [".ttf", ".ttc", ".otf"].iter().any(|e| path.ends_with(e)) {
                        memory.font_files += value;
                    } else if path.contains("/fontconfig/") {
                        memory.fontconfig += value;
                    }
                }
                "Private_Dirty:" => memory.dirty += value,
                _ => {}
            }
        }
        memory
    }

    fn stage(start: Instant, name: &str) {
        let at = start.elapsed();
        let m = memory();
        println!(
            "stage={name} t_ms={:.1} pss={} dirty={} font_files={} fontconfig={}",
            at.as_secs_f64() * 1e3,
            m.pss,
            m.dirty,
            m.font_files,
            m.fontconfig
        );
    }

    /// Returns free heap pages to the kernel, so a stage shows what is in use.
    fn trim_heap() {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: glibc allows this at any time.
        unsafe {
            malloc_trim(0);
        }
    }

    pub fn json_string(text: &str) -> String {
        let mut out = String::from("\"");
        for c in text.chars() {
            match c {
                '"' | '\\' => {
                    out.push('\\');
                    out.push(c);
                }
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    fn dump(set: &Fontset, buffer: &Buffer, text: &str, weight: u16) {
        for run in buffer.layout_runs() {
            let mut glyphs = Vec::new();
            for g in run.glyphs {
                let face = set.system.db().face(g.font_id);
                let file = face
                    .and_then(|f| source_path(&f.source))
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                glyphs.push(format!(
                    "{{\"file\":{},\"index\":{},\"id\":{},\"start\":{},\"end\":{},\"level\":{},\"x\":{},\
                     \"w\":{},\"dx\":{},\"dy\":{}}}",
                    json_string(&file),
                    face.map_or(0, |f| f.index),
                    g.glyph_id,
                    g.start,
                    g.end,
                    g.level.number(),
                    g.x,
                    g.w / g.font_size,
                    g.x_offset,
                    g.y_offset
                ));
            }
            println!(
                "{{\"text\":{},\"weight\":{weight},\"rtl\":{},\"width\":{},\"glyphs\":[{}]}}",
                json_string(text),
                run.rtl,
                run.line_w,
                glyphs.join(",")
            );
        }
    }

    fn write_sheet(path: &PathBuf, bitmaps: &[Bitmap]) -> Result<()> {
        let width = bitmaps.iter().map(|b| b.width).max().unwrap_or(1);
        let height: usize = bitmaps.iter().map(|b| b.height).sum();
        let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
        for bitmap in bitmaps {
            for y in 0..bitmap.height {
                for x in 0..width {
                    let [r, g, b, a] = if x < bitmap.width {
                        bitmap.pixels[y * bitmap.width + x]
                    } else {
                        [0; 4]
                    };
                    let over = |c: u8| {
                        ((u32::from(c) * u32::from(a) + 40 * (255 - u32::from(a))) / 255) as u8
                    };
                    out.extend([over(r), over(g), over(b)]);
                }
            }
        }
        fs::write(path, out)?;
        Ok(())
    }

    pub fn run() -> Result<()> {
        let start = Instant::now();
        let options = parse_args(env::args().skip(1))?;
        let labels: Vec<String> = match &options.labels {
            Some(file) => fs::read_to_string(file)?
                .lines()
                .map(str::to_owned)
                .collect(),
            None => LABELS.iter().map(|s| (*s).to_owned()).collect(),
        };
        let report = !options.dump;
        if report {
            stage(start, "start");
        }
        let mut set = Fontset::new(&options)?;
        if report {
            stage(start, "ui-font");
        }

        let mut cache = SwashCache::new();
        let mut bitmaps = Vec::new();
        let mut times = Vec::new();
        for label in &labels {
            let begin = Instant::now();
            let buffer = set.shape(label, &options)?;
            let bitmap = draw(&mut set, &mut cache, &buffer, options.scale);
            times.push(begin.elapsed());
            if bitmaps.is_empty() && report {
                stage(start, "first-label");
            }
            bitmaps.push(bitmap);
            if options.dump {
                dump(&set, &buffer, label, options.weight);
            }
        }
        if let Some(path) = &options.ppm {
            write_sheet(path, &bitmaps)?;
        }
        if !report {
            return Ok(());
        }
        stage(start, "all-labels");

        // The second pass is what a label costs when its fonts are there.
        let begin = Instant::now();
        for label in &labels {
            let buffer = set.shape(label, &options)?;
            draw(&mut set, &mut cache, &buffer, options.scale);
        }
        let warm = begin.elapsed() / u32::try_from(labels.len().max(1))?;

        println!(
            "labels={} faces={} files={} warm_label_us={} slowest_label_ms={:.1} lookups_ms={:?}",
            labels.len(),
            set.system.db().len(),
            set.files.len(),
            warm.as_micros(),
            times.iter().max().map_or(0.0, |t| t.as_secs_f64() * 1e3),
            set.lookups
                .iter()
                .map(|d| (d.as_secs_f64() * 1e4).round() / 10.0)
                .collect::<Vec<_>>()
        );
        println!("family={:?}", set.family);
        for (file, index) in &set.files {
            println!("font={} face={index}", file.display());
        }

        drop(cache);
        set.library = None;
        trim_heap();
        stage(start, "no-fontconfig");
        if options.drop {
            drop(set);
            trim_heap();
            stage(start, "bitmaps-only");
        }
        let kept: usize = bitmaps.iter().map(|b| b.pixels.len() * 4).sum();
        println!("bitmaps_kb={}", kept / 1024);
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::text::{Fonts, fc_weight, json_string, language_of, parse_args};

    fn args(line: &str) -> impl Iterator<Item = String> {
        line.split_whitespace().map(str::to_owned)
    }

    #[test]
    fn the_default_asks_fontconfig_for_single_files() -> anyhow::Result<()> {
        let options = parse_args(args(""))?;
        assert_eq!(options.fonts, Fonts::Matched);
        assert_eq!((options.weight, options.drop), (500, false));
        Ok(())
    }

    #[test]
    fn bad_arguments_are_errors() {
        assert!(parse_args(args("--fonts all")).is_err());
        assert!(parse_args(args("--size 0")).is_err());
        assert!(parse_args(args("--width")).is_err());
    }

    #[test]
    fn plain_chinese_means_simplified() -> anyhow::Result<()> {
        assert_eq!(parse_args(args("--locale zh"))?.locale, "zh-cn");
        assert_eq!(parse_args(args("--locale ar"))?.locale, "ar");
        Ok(())
    }

    #[test]
    fn a_named_instance_is_not_a_face() {
        assert_eq!(super::face_index(393_216), 0);
        assert_eq!(super::face_index(2), 2);
    }

    #[test]
    fn weights_follow_fontconfig() {
        assert_eq!([400, 500, 600, 700].map(fc_weight), [80, 100, 180, 200]);
    }

    #[test]
    fn missing_letters_choose_the_language() {
        assert_eq!(language_of(&['ع'], "en"), "ar");
        assert_eq!(language_of(&['ع'], "fa-IR"), "fa-IR");
        assert_eq!(language_of(&['ह'], "ar"), "hi");
        assert_eq!(language_of(&['中'], "ja"), "ja");
        assert_eq!(language_of(&['…'], "pt"), "pt");
    }

    #[test]
    fn labels_survive_json() {
        assert_eq!(json_string("a\"\\\n"), r#""a\"\\\u000a""#);
    }
}
