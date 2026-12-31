fn main() {
    pkg_config::Config::new()
        .statik(false)
        .probe("xkbcommon")
        .unwrap_or_else(|e| panic!("missing system library `xkbcommon`: {e}"));

    cc::Build::new()
        .include("third_party/quickjs")
        .file("third_party/quickjs/cutils.c")
        .file("third_party/quickjs/libbf.c")
        .file("third_party/quickjs/libregexp.c")
        .file("third_party/quickjs/libunicode.c")
        .file("third_party/quickjs/quickjs.c")
        .file("third_party/qjs_shim.c")
        .define("_GNU_SOURCE", None)
        .flag_if_supported("-std=gnu11")
        .flag_if_supported("-funsigned-char")
        .flag_if_supported("-Wno-implicit-fallthrough")
        .flag_if_supported("-Wno-sign-compare")
        .flag_if_supported("-Wno-missing-field-initializers")
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-unused-but-set-variable")
        .flag_if_supported("-Wno-array-bounds")
        .flag_if_supported("-Wno-format-truncation")
        .flag_if_supported("-Wno-maybe-uninitialized")
        .flag_if_supported("-Wno-unterminated-string-initialization")
        .opt_level_str("z")
        .compile("quickjs_apanel");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=third_party/qjs_shim.c");
}
