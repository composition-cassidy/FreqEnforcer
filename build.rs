fn main() {
    println!("cargo:rerun-if-changed=vendor");
    let version = env!("CARGO_PKG_VERSION");
    let macros = [format!("VER_COMMA={},0", version.replace('.', ",")), format!("VER_TEXT=\"{version}\"")];
    println!("cargo:rerun-if-changed=assets/icon.ico");
    embed_resource::compile("packaging/app.rc", macros).manifest_optional().unwrap();
    cc::Build::new()
        .cpp(true)
        .opt_level(2)
        .warnings(false)
        .include("vendor/world")
        .files(
            ["cheaptrick", "common", "d4c", "fft", "harvest", "matlabfunctions", "stonemask", "synthesis"]
                .map(|f| format!("vendor/world/{f}.cpp")),
        )
        .compile("world");
    cc::Build::new()
        .cpp(true)
        .opt_level(2)
        .warnings(false)
        .define("NOMINMAX", None)
        .define("_USE_MATH_DEFINES", None)
        .file("vendor/rubberband/single/RubberBandSingle.cpp")
        .compile("rubberband");
}
