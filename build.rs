fn main() {
    println!("cargo:rerun-if-changed=assets/icons.rc");
    println!("cargo:rerun-if-changed=assets/VolumeMIDIControl.manifest");
    println!("cargo:rerun-if-changed=assets/volume-midi-control.ico");
    println!("cargo:rerun-if-changed=assets/tray-dark.ico");
    println!("cargo:rerun-if-changed=assets/tray-light.ico");
    embed_resource::compile("assets/icons.rc", embed_resource::NONE)
        .manifest_required()
        .expect("embed Windows visual styles and icons");
}
