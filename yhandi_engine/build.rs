use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=shaders/ui.vert");
    println!("cargo:rerun-if-changed=shaders/ui.frag");
    println!("cargo:rerun-if-changed=shaders/ui_gl.vert");
    println!("cargo:rerun-if-changed=shaders/ui_gl.frag");
    
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    
    let status_vert = Command::new("glslc")
        .args(&["shaders/ui.vert", "-o"])
        .arg(out_dir.join("ui.vert.spv"))
        .status();
        
    let status_frag = Command::new("glslc")
        .args(&["shaders/ui.frag", "-o"])
        .arg(out_dir.join("ui.frag.spv"))
        .status();
        
    match (status_vert, status_frag) {
        (Ok(s1), Ok(s2)) if s1.success() && s2.success() => {}
        _ => {
            panic!("Failed to compile Vulkan shaders using glslc. Ensure shaderc is installed in nix-shell.");
        }
    }
}
