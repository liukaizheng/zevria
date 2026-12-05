fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app-icon.rc");
    println!("cargo:rerun-if-changed=assets/app-icon.ico");
    embed_resource::compile_for("app-icon.rc", ["zevria-desktop"], embed_resource::NONE)
        .manifest_required()
        .expect("embed the Zevria Desktop icon in the Windows executable");
}
