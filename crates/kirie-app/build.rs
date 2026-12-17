fn main() {
    println!("cargo:rerun-if-changed=kirie.rc");
    println!("cargo:rerun-if-changed=kirie.exe.manifest");
    println!("cargo:rerun-if-changed=../../assets/kirie.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("kirie.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}
