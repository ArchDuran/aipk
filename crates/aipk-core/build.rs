// Rebuild when the embedded templates change (include_dir does not track the directory itself).
fn main() {
    println!("cargo:rerun-if-changed=../../templates");
}
