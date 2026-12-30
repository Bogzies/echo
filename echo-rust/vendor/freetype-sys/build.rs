use std::path::Path;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let t = to.join(e.file_name());
        if e.path().is_dir() { copy(&e.path(), &t) } else { std::fs::copy(e.path(), t).map(|_| ()).unwrap() }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // built from a copy in the output folder: Microsoft's compiler can't open paths over 260 characters
    let root = Path::new(&std::env::var("OUT_DIR").unwrap()).join("ft");
    let here = std::path::absolute("freetype2").unwrap();
    copy(Path::new(&format!(r"\\?\{}", here.display())), &root);
    let mut b = cc::Build::new();
    b.warnings(false)
        .include(root.join("include"))
        .define("FT2_BUILD_LIBRARY", None)
        .define("FT_CONFIG_MODULES_H", "<echo_modules.h>");
    for f in ["autofit/autofit", "base/ftbase", "base/ftbitmap", "base/ftdebug", "base/ftglyph", "base/ftinit", "base/ftmm", "base/ftsystem", "psnames/psnames", "sfnt/sfnt", "smooth/smooth", "truetype/truetype", "gzip/ftgzip"] {
        b.file(root.join(format!("src/{f}.c")));
    }
    b.compile("freetype2");
}
