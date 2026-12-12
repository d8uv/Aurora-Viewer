use std::{env, fs, path::PathBuf};

fn main() {
    // Rust's #[path] changes a file module's child search directory. Rebase only
    // those declarations; the implementation and tests remain upstream's.
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo supplies the manifest directory"));
    let source = root
        .join("../aurora-viewer/src/world/chat_log.rs")
        .canonicalize()
        .expect("upstream chat log");
    let children = source.with_extension("");
    println!("cargo:rerun-if-changed={}", source.display());
    let mut generated = String::new();
    for line in fs::read_to_string(&source).expect("read upstream chat log").lines() {
        if let Some(name) = line.strip_prefix("pub mod ").and_then(|s| s.strip_suffix(';')) {
            let file = children.join(format!("{name}.rs"));
            let file = if file.is_file() { file } else { children.join(name).join("mod.rs") };
            assert!(file.is_file(), "missing upstream module: {name}");
            generated.push_str(&format!("#[path = {:?}]\n", file.to_string_lossy()));
        }
        generated.push_str(line.strip_prefix("//!").map_or(line.to_owned(), |doc| format!("//{doc}")).as_str());
        generated.push('\n');
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo supplies the output directory"));
    fs::write(out.join("desktop_chat_log.rs"), generated).expect("write upstream module adapter");
    for (source, signature, output) in [
        ("world/mod.rs", "fn saved_prefix(timestamp: u32)", "desktop_saved.rs"),
        ("world/groups.rs", "pub fn notice_chat_text(", "desktop_notice.rs"),
        ("ui/land/mod.rs", "pub(crate) fn months()", "desktop_months.rs"),
        ("world/social.rs", "fn online_text(", "desktop_presence.rs"),
    ] {
        let source = root.join("../aurora-viewer/src").join(source);
        println!("cargo:rerun-if-changed={}", source.display());
        let text = fs::read_to_string(source).expect("read upstream transcript semantics");
        let start = text.find(signature).expect("upstream transcript helper");
        let rest = &text[start..];
        let end = rest.find("\n}").expect("upstream helper end") + 2;
        let function = if rest.starts_with("fn ") {
            format!("pub {}", &rest[..end])
        } else {
            rest[..end].to_owned()
        };
        let header = text.split("\n//!").next().expect("upstream copyright header");
        fs::write(out.join(output), format!("{header}\n\n{function}\n")).expect("write upstream helper adapter");
    }
    let names = root.join("../aurora-viewer/src/world/names.rs");
    println!("cargo:rerun-if-changed={}", names.display());
    let names = fs::read_to_string(names).expect("read upstream name formatting");
    let block = |signature: &str, end: &str| {
        let start = names.find(signature).expect("upstream name formatter");
        let rest = &names[start..];
        &rest[..rest.find(end).expect("upstream name formatter end") + end.len()]
    };
    let header = names.split("\n//!").next().expect("upstream names copyright header");
    let options = block("pub struct NameOptions {", "\n}");
    let default = block("impl Default for NameOptions {", "\n}");
    let complete = block("pub fn complete(&self,", "\n    }");
    let display = block("pub fn user_name_for_display(&self,", "\n    }");
    let stem = block("pub fn user_name(&self)", "\n    }").replace("pub fn user_name(", "pub fn transcript_stem(");
    fs::write(
        out.join("desktop_names.rs"),
        format!("{header}\n\n{options}\n{default}\nimpl AvatarName {{\n{complete}\n{display}\n{stem}\n}}\n"),
    )
    .expect("write upstream name formatter adapter");

    let inventory = root.join("../aurora-viewer/src/world/inventory.rs");
    println!("cargo:rerun-if-changed={}", inventory.display());
    let inventory = fs::read_to_string(inventory).expect("read upstream inventory cache");
    let function = |signature: &str| {
        let start = inventory.find(signature).expect("upstream inventory cache helper");
        let rest = &inventory[start..];
        &rest[..rest.find("\n}").expect("upstream cache helper end") + 2]
    };
    let version = inventory
        .lines()
        .find(|line| line.starts_with("const CACHE_VERSION:"))
        .expect("cache version");
    let types = &inventory[inventory.find("struct CachedFolder {").expect("cached folder")
        ..inventory.find("/// The document of the cache file").expect("cache encoder")];
    let writer = function("fn write_cache<");
    let calling_card = function("fn calling_card_target(");
    let reader = function("fn read_cache_with_timeout(");
    let decoder = &reader[reader.find("    let (doc, _)").expect("cache document decoder")..];
    let decoder = decoder.replace("crate::natural_order::", "natural_order::");
    let header = inventory.split("\n//!").next().expect("inventory copyright header");
    fs::write(
        out.join("desktop_inventory_cache.rs"),
        format!("{header}\n\n{version}\n{types}\n{writer}\n{calling_card}\nfn decode_cache(bytes: Vec<u8>) -> Option<CachedInventory> {{\n{decoder}\n"),
    )
    .expect("write upstream inventory cache adapter");

    let mut paths = String::new();
    for (source, signature, output) in [
        ("settings.rs", "pub(crate) fn default_config_root()", false),
        ("settings.rs", "pub(crate) fn default_cache_root()", false),
        ("logging.rs", "pub fn logs_dir()", false),
        ("cache_location.rs", "pub fn root_for(", false),
        ("settings.rs", "    pub fn saved_text(", true),
    ] {
        let file = root.join("../aurora-viewer/src").join(source);
        println!("cargo:rerun-if-changed={}", file.display());
        let text = fs::read_to_string(file).expect("upstream storage paths");
        let start = text.find(signature).expect("upstream path helper");
        let rest = &text[start..];
        let end_marker = if output { "\n    }" } else { "\n}" };
        let end = rest.find(end_marker).expect("path helper end") + end_marker.len();
        if output {
            fs::write(
                out.join("desktop_cache_choice.rs"),
                format!("impl Settings {{\n{}\n}}\n", &rest[..end]),
            )
            .expect("cache choice helper");
        } else {
            paths.push_str(&rest[..end]);
            paths.push('\n');
        }
        if source == "cache_location.rs" {
            paths.push_str(
                text.lines()
                    .find(|line| line.starts_with("pub const ROOT_NAME:"))
                    .expect("cache root name"),
            );
            paths.push('\n');
        }
    }
    fs::write(out.join("desktop_paths.rs"), paths).expect("upstream storage path adapter");
}
