//! Asks fontconfig for single font files. It is opened while the program
//! runs: only the process that draws labels needs it, and where it is missing
//! the dock is there without labels.

use std::{
    ffi::{CStr, CString, OsStr, c_char, c_int, c_uint, c_void},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    ptr::{NonNull, null_mut},
};

const MATCH_PATTERN: c_int = 0;
const RESULT_MATCH: c_int = 0;

/// Declares the functions with their C types, and how to find them.
macro_rules! functions {
    ($($name:ident: fn($($type:ty),*) $(-> $result:ty)?;)+) => {
        #[allow(non_snake_case)]
        struct Functions {
            $($name: unsafe extern "C" fn($($type),*) $(-> $result)?,)+
        }

        #[allow(non_snake_case)]
        impl Functions {
            /// `None` if the library or one of them is missing.
            fn load() -> Option<Self> {
                // SAFETY: the name ends with a zero. What fontconfig runs
                // when it is loaded expects nothing of the program.
                let library = unsafe {
                    libc::dlopen(c"libfontconfig.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL)
                };
                let library = NonNull::new(library)?;
                // It stays open: the process is short.
                $(
                    let name = concat!(stringify!($name), "\0");
                    // SAFETY: the library is open, and the name ends with a zero.
                    let found = unsafe { libc::dlsym(library.as_ptr(), name.as_ptr().cast()) };
                    let found = NonNull::new(found)?.as_ptr();
                    // SAFETY: fontconfig.h declares the function of this name
                    // with these types, which are part of the ABI `.so.1`.
                    let $name = unsafe {
                        std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn($($type),*) $(-> $result)?,
                        >(found)
                    };
                )+
                Some(Self { $($name),+ })
            }
        }
    };
}

functions! {
    FcInit: fn() -> c_int;
    FcPatternCreate: fn() -> *mut c_void;
    FcPatternDestroy: fn(*mut c_void);
    FcPatternAddString: fn(*mut c_void, *const c_char, *const u8) -> c_int;
    FcPatternAddInteger: fn(*mut c_void, *const c_char, c_int) -> c_int;
    FcPatternAddCharSet: fn(*mut c_void, *const c_char, *const c_void) -> c_int;
    FcPatternGetString: fn(*const c_void, *const c_char, c_int, *mut *mut u8) -> c_int;
    FcPatternGetInteger: fn(*const c_void, *const c_char, c_int, *mut c_int) -> c_int;
    FcCharSetCreate: fn() -> *mut c_void;
    FcCharSetDestroy: fn(*mut c_void);
    FcCharSetAddChar: fn(*mut c_void, c_uint) -> c_int;
    FcConfigSubstitute: fn(*mut c_void, *mut c_void, c_int) -> c_int;
    FcDefaultSubstitute: fn(*mut c_void);
    FcFontMatch: fn(*mut c_void, *mut c_void, *mut c_int) -> *mut c_void;
    FcWeightFromOpenType: fn(c_int) -> c_int;
}

/// One face of a font file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    pub file: PathBuf,
    pub index: u32,
}

/// The user's font settings.
pub struct Fontconfig(Functions);

impl Fontconfig {
    /// Takes long, up to seconds, where fontconfig has no cache yet.
    pub fn open() -> Option<Self> {
        let functions = Functions::load()?;
        // SAFETY: this process has one thread.
        (unsafe { (functions.FcInit)() } != 0).then_some(Self(functions))
    }

    /// The face for a family, a weight as CSS counts and a language,
    /// preferably one with all of `chars`. There is nearly always one, but it
    /// need not have them.
    pub fn find(&self, family: &str, weight: u16, language: &str, chars: &[char]) -> Option<Face> {
        let f = &self.0;
        let family = CString::new(family).ok()?;
        let language = CString::new(language).ok()?;
        // SAFETY: each pattern and set of characters is made, used and
        // destroyed here, and the functions take null for the current
        // settings. A pattern copies what is added to it, and the name of the
        // file is copied before its pattern goes. Out of memory, the create
        // functions give null, which is checked.
        unsafe {
            let pattern = (f.FcPatternCreate)();
            if pattern.is_null() {
                return None;
            }
            (f.FcPatternAddString)(pattern, c"family".as_ptr(), family.as_ptr().cast());
            (f.FcPatternAddString)(pattern, c"lang".as_ptr(), language.as_ptr().cast());
            let weight = (f.FcWeightFromOpenType)(weight.into());
            (f.FcPatternAddInteger)(pattern, c"weight".as_ptr(), weight);
            let set = (f.FcCharSetCreate)();
            if !set.is_null() {
                for &c in chars {
                    (f.FcCharSetAddChar)(set, c.into());
                }
                if !chars.is_empty() {
                    (f.FcPatternAddCharSet)(pattern, c"charset".as_ptr(), set);
                }
                (f.FcCharSetDestroy)(set);
            }
            (f.FcConfigSubstitute)(null_mut(), pattern, MATCH_PATTERN);
            (f.FcDefaultSubstitute)(pattern);
            let mut result = RESULT_MATCH;
            let found = (f.FcFontMatch)(null_mut(), pattern, &raw mut result);
            (f.FcPatternDestroy)(pattern);
            if found.is_null() {
                return None;
            }
            let mut file: *mut u8 = null_mut();
            let got = (f.FcPatternGetString)(found, c"file".as_ptr(), 0, &raw mut file);
            let file = (got == RESULT_MATCH && !file.is_null()).then(|| {
                let bytes = CStr::from_ptr(file.cast()).to_bytes();
                PathBuf::from(OsStr::from_bytes(bytes))
            });
            let mut index = 0;
            (f.FcPatternGetInteger)(found, c"index".as_ptr(), 0, &raw mut index);
            (f.FcPatternDestroy)(found);
            Some(Face {
                file: file?,
                // The upper half is the named instance of a variable font.
                index: index.cast_unsigned() & 0xFFFF,
            })
        }
    }
}
