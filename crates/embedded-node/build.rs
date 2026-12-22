use std::path::PathBuf;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let libnode_root = workspace_root.join("target").join("libnode-v24.10.0");
    let include_node = libnode_root
        .join("node-v24.10.0")
        .join("include")
        .join("node");

    assert!(
        libnode_root.join("libnode.lib").is_file(),
        "missing libnode.lib at {}",
        libnode_root.display()
    );
    assert!(
        include_node.join("node.h").is_file(),
        "missing node.h at {}",
        include_node.display()
    );

    println!("cargo:rerun-if-changed=src/bridge.cpp");
    println!(
        "cargo:rerun-if-changed={}",
        include_node.join("node.h").display()
    );
    let libnode_lib = libnode_root.join("libnode.lib");
    println!("cargo:rerun-if-changed={}", libnode_lib.display());

    // Generate PE export forwarders so native .node addons that delay-load
    // NODE.EXE/node.exe via GetModuleHandle(NULL) resolve N-API and libuv
    // symbols directly against libnode.dll.
    let lib_bytes = std::fs::read(&libnode_lib).expect("read libnode.lib");
    let needle = b"\0libnode.dll\0";
    let mut symbols = std::collections::BTreeSet::new();
    let mut pos = 0;
    while let Some(rel) = lib_bytes[pos..].windows(needle.len()).position(|w| w == needle) {
        let end = pos + rel;
        let mut start = end;
        while start > 0 && lib_bytes[start - 1] != 0 {
            start -= 1;
        }
        if let Ok(sym) = std::str::from_utf8(&lib_bytes[start..end])
            && (sym.starts_with("napi_") || sym.starts_with("node_api_") || sym.starts_with("uv_"))
            && sym
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            symbols.insert(sym.to_owned());
        }
        pos = end + needle.len();
    }
    assert!(
        !symbols.is_empty(),
        "no napi_/node_api_/uv_ symbols extracted from {}",
        libnode_lib.display()
    );
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut exports_inc = String::new();
    for sym in &symbols {
        exports_inc.push_str(&format!(
            "#pragma comment(linker, \"/export:{sym}=libnode.{sym}\")\n"
        ));
    }
    std::fs::write(out_dir.join("libnode_exports.inc"), exports_inc)
        .expect("write libnode_exports.inc");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .file("src/bridge.cpp")
        .include(&include_node)
        .include(&out_dir)
        .flag_if_supported("/std:c++20")
        .flag_if_supported("/EHsc")
        .flag_if_supported("/MD")
        .flag_if_supported("/utf-8")
        .flag_if_supported("/Zc:__cplusplus")
        .flag_if_supported("/wd4100")
        .flag_if_supported("/wd4251")
        .flag_if_supported("/wd4275")
        .define("NODE_SHARED_MODE", None)
        .define("USING_V8_SHARED", None)
        .define("USING_V8_PLATFORM_SHARED", None)
        .define("USING_UV_SHARED", None)
        .define("NOMINMAX", None)
        .define("WIN32_LEAN_AND_MEAN", None)
        .define("_HAS_EXCEPTIONS", "1")
        .compile("dshr_embedded_node_bridge");

    println!("cargo:rustc-link-search=native={}", libnode_root.display());
    println!("cargo:rustc-link-lib=dylib=libnode");
}
