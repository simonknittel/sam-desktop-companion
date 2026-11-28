//! Embeds the icon of SAM and the version resource into the Windows program.
//! `assets/windows/icon.ico` is made from `assets/icon.svg` with resvg: PNG
//! images of 16 to 256 pixels.

use std::env;
use std::fs;
use std::path::Path;

const RESOURCE_FILE: &str = "assets/windows/sam-desktop-companion.rc";

/// The resource file includes it. The resource compiler finds it in OUT_DIR.
const VERSION_HEADER_FILE: &str = "program_version.h";

fn package_variable(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("Cargo did not set {name}"))
}

/// Only the version of the package, thus the header is the same on each
/// build computer
fn write_version_header() {
    let numbers = ["MAJOR", "MINOR", "PATCH"]
        .map(|part| package_variable(&format!("CARGO_PKG_VERSION_{part}")))
        .join(",");
    let header = format!(
        "#define PROGRAM_VERSION_NUMBERS {numbers},0\n#define PROGRAM_VERSION_TEXT \"{}\"\n",
        package_variable("CARGO_PKG_VERSION")
    );
    let path = Path::new(&package_variable("OUT_DIR")).join(VERSION_HEADER_FILE);
    if let Err(error) = fs::write(path, header) {
        panic!("the version of the program was not written: {error}");
    }
}

fn main() {
    println!("cargo:rerun-if-changed={RESOURCE_FILE}");
    println!("cargo:rerun-if-changed=assets/windows/icon.ico");

    // The target of the build, not the system that runs the build script
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    write_version_header();
    if let Err(error) =
        embed_resource::compile(RESOURCE_FILE, embed_resource::NONE).manifest_required()
    {
        panic!("the resources of the program were not embedded: {error}");
    }
}
