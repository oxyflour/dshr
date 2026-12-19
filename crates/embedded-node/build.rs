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

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .file("src/bridge.cpp")
        .include(&include_node)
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
