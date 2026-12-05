fn main() {
    println!("cargo:rerun-if-changed=assets/etherisub.rc");
    println!("cargo:rerun-if-changed=assets/etherisub.ico");
    embed_resource::compile("assets/etherisub.rc", embed_resource::NONE)
        .manifest_required()
        .expect("embed the Etherisub Windows icon");
}
