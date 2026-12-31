fn main() {
    let directory = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{directory}/../link.ld");
    println!("cargo:rerun-if-changed={directory}/../link.ld");
}
