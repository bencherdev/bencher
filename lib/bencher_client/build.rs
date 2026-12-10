#![expect(clippy::unwrap_used, reason = "build script, not production code")]

#[cfg(unix)]
use std::os::unix;
use std::{fs, path::Path};

fn main() {
    let src = "../../services/api/openapi.json";
    println!("cargo:rerun-if-changed={src}");
    let file = fs::File::open(src).unwrap();
    let spec = serde_json::from_reader(file).unwrap();
    let mut settings = progenitor::GenerationSettings::default();
    settings.with_interface(progenitor::InterfaceStyle::Builder);
    let generator = progenitor::Generator::build(&settings, &spec).unwrap();

    let tokens = generator.generate_sdk().into_stream();
    let ast = syn::parse2(tokens).unwrap();
    let content = prettyplease::unparse(&ast);

    let out_file = Path::new(&std::env::var("OUT_DIR").unwrap())
        .to_path_buf()
        .join("codegen.rs");

    #[cfg(unix)]
    {
        let _rm = fs::remove_file("./codegen.rs");
        let _s = unix::fs::symlink(&out_file, "./codegen.rs");
    }

    fs::write(out_file, content).unwrap();
}
