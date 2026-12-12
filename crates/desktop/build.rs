fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // Expanding a transcript group adds layout frames around the hosted cards.
        // Reserve virtual stack space for the Windows UI thread.
        println!("cargo:rustc-link-arg-bin=dshr=/STACK:4194304");
    }
}
