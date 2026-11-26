//! Embeds the icon of SAM into the Windows program. `assets/windows/icon.ico`
//! is made from `assets/icon.svg` with resvg: PNG images of 16 to 256 pixels.

const RESOURCE_FILE: &str = "assets/windows/sam-desktop-companion.rc";

fn main() {
    println!("cargo:rerun-if-changed={RESOURCE_FILE}");
    println!("cargo:rerun-if-changed=assets/windows/icon.ico");

    // The target of the build, not the system that runs the build script
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if let Err(error) =
        embed_resource::compile(RESOURCE_FILE, embed_resource::NONE).manifest_required()
    {
        panic!("the icon of the program was not embedded: {error}");
    }
}
