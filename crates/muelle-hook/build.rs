fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Windows resources: other targets have nothing to embed, and a `windres`
    // on the PATH would hand their linker a Windows object.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resources = winresource::WindowsResource::new();
    // The DLL is loaded into other programs: complete publisher details, as
    // on muelle.exe, are what antivirus heuristics expect (issue #82), and
    // code signing checks that every signed file names the same product.
    resources.set("ProductName", "Muelle");
    resources.set("FileDescription", "Muelle genie minimize hook");
    resources.set("CompanyName", "Muelle");
    resources.set("LegalCopyright", "Copyright (c) 2026 Muelle contributors");
    resources.set("OriginalFilename", "muelle_hook.dll");
    resources.set("InternalName", "muelle_hook");
    if let Err(error) = resources.compile() {
        println!("cargo:warning=no se pudieron incrustar los recursos: {error}");
    }
}
