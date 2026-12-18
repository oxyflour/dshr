fn main() {
    let path = "compat/client-registry-0.3.json";
    println!("cargo:rerun-if-changed={path}");
    let registry: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let identities: Vec<_> = registry
        .iter()
        .map(|row| (row["id"].as_str().unwrap(), row["name"].as_str().unwrap()))
        .collect();
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("client-identities.rs"), format!("&{identities:?}")).unwrap();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // Expanding a transcript group adds layout frames around the hosted cards.
        // Reserve virtual stack space for the Windows UI thread.
        println!("cargo:rustc-link-arg-bin=dshr=/STACK:4194304");
    }
}
